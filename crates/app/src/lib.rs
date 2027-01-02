// SPDX-License-Identifier: AGPL-3.0-only
//! Open Surround GUI (iced, Elm architecture). Plan section 11.
//!
//! The app runs as an iced *daemon*: closing the window keeps audio running
//! and the tray icon re-opens it. The view is a pure function of [`App`]
//! state, so every screen is snapshot-tested headlessly.

pub mod autostart;
pub mod fields;
pub mod mixer;
pub mod platform;
pub mod single;
mod spectrum;
pub mod tray;
mod ui;
pub mod update;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use automode::{AppOverride, Category, Decision, Fallback, KnownApps, Os, PlayingApp};
use eq::{Band, BandType, DynamicBand, DynamicDirection, DynamicPreset, PresetKind};
use iced::{Element, Subscription, Task, Theme, window};
use layout_detect::Layout;
use presets::mix::{MAIN_PROFILE, MonitorChoice, Profile, ProfileChoice};
use presets::{HrtfSetting, NamedEq, PresetData, PresetFile, Settings, Store};
use renderers::{GlobalParams, LatencyMode, LayoutField, LayoutParams, OutputMode};
use runtime::StatusSnapshot;

use crate::fields::GlobalField;
use crate::platform::{OutputChoice, Running};
use crate::tray::{Tray, TrayEvent, TrayQueue};

/// App ID used on every platform (plan section 2). Never change after release.
pub const APP_ID: &str = "org.bennas.opensurround";
/// The name people see. Beta builds (`OPENSURROUND_CHANNEL=beta`) say so.
#[cfg(not(beta_channel))]
pub const APP_NAME: &str = "Open Surround";
#[cfg(beta_channel)]
pub const APP_NAME: &str = "Open Surround Beta";
/// Version as shown in the app ("0.1.0", or "0.1.0 beta").
#[cfg(not(beta_channel))]
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(beta_channel)]
pub const APP_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " beta");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Home,
    Surround,
    Eq,
    Dynamic,
    Mixer,
    Screens,
    Profiles,
    AutoMode,
    Device,
    Settings,
}

/// One of an app's bypass switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BypassPart {
    Surround,
    Eq,
    Dynamic,
    Placement,
}

impl BypassPart {
    pub fn get(self, b: &renderers::Bypass) -> bool {
        match self {
            BypassPart::Surround => b.surround,
            BypassPart::Eq => b.eq,
            BypassPart::Dynamic => b.dynamic,
            BypassPart::Placement => b.placement,
        }
    }

    pub fn set(self, b: &mut renderers::Bypass, on: bool) {
        match self {
            BypassPart::Surround => b.surround = on,
            BypassPart::Eq => b.eq = on,
            BypassPart::Dynamic => b.dynamic = on,
            BypassPart::Placement => b.placement = on,
        }
    }
}

/// A problem with one app's audio, shown as a notice naming the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppIssue {
    /// Its audio can't be captured.
    CaptureFailed,
    /// Mono content (not on pass-through): passes through unprocessed.
    Mono,
    /// Mono content played with full surround anyway (the user's choice).
    MonoProcessed,
    /// On pass-through but playing stereo or more: processing would help.
    PassthroughImprovable,
    /// A channel pattern that isn't a standard layout.
    Nonstandard,
    /// Stopped until its format changes.
    Stopped,
}

/// Every app notice to show now (dismissed ones included; the caller
/// filters).
pub fn app_issues(app: &App) -> Vec<(&mixer::MixerRow, AppIssue)> {
    let mut out = Vec::new();
    if !app.per_app {
        return out;
    }
    for r in &app.mixer_rows {
        if r.error.is_some() {
            out.push((r, AppIssue::CaptureFailed));
            continue;
        }
        if !r.playing {
            continue;
        }
        let passthrough = app.settings.app_mix(&r.id).passthrough || !app.settings.enabled;
        if r.stopped {
            out.push((r, AppIssue::Stopped));
        } else if passthrough {
            // Mono on pass-through is fine; anything else could sound
            // better processed.
            if !r.mono && r.layout.is_some() && app.settings.enabled {
                out.push((r, AppIssue::PassthroughImprovable));
            }
        } else if r.mono {
            // Mono on a side screen is placed there: that's supported.
            let placed = r
                .screen
                .as_deref()
                .is_some_and(|s| app.settings.monitors.placement_for(s).is_some());
            if !placed {
                out.push((
                    r,
                    if app.settings.global.process_mono {
                        AppIssue::MonoProcessed
                    } else {
                        AppIssue::Mono
                    },
                ));
            }
        } else if r.nonstandard {
            out.push((r, AppIssue::Nonstandard));
        }
    }
    out
}

impl Screen {
    pub const ALL: [Screen; 10] = [
        Screen::Home,
        Screen::Mixer,
        Screen::Screens,
        Screen::Surround,
        Screen::Eq,
        Screen::Dynamic,
        Screen::Profiles,
        Screen::AutoMode,
        Screen::Device,
        Screen::Settings,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Screen::Home => "Home",
            Screen::Surround => "Surround",
            Screen::Eq => "EQ",
            Screen::Dynamic => "Dynamic presets",
            Screen::Mixer => "Mixer",
            Screen::Screens => "Screens",
            Screen::Profiles => "Profiles",
            Screen::AutoMode => "Auto mode",
            Screen::Device => "Device",
            Screen::Settings => "Settings",
        }
    }
}

/// Which file dialog a picked path belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePurpose {
    ImportPreset,
    ExportEqSlot,
    ExportDynamic,
    ExportSurround,
    ExportBundle,
    HeadphoneEq,
    Sofa,
}

/// Dynamic-band numeric fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynField {
    Freq,
    Q,
    Threshold,
    Ratio,
    Attack,
    Release,
    Max,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: String,
}

/// Which set of speakers the placement canvas shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakerView {
    /// Where each channel should sound from (virtual speakers).
    Sound,
    /// Where the real speakers stand (surround-speaker mode).
    Real,
}

/// A speaker on the placement canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakerPick {
    /// A virtual speaker (slot, see `renderers::speakers::SLOT_CHANNELS`).
    Sound(usize),
    /// A real speaker (device channel index).
    Real(usize),
}

#[derive(Debug, Clone)]
pub enum Message {
    Navigate(Screen),
    Tick,
    WindowClosed(window::Id),
    CloseRequested(window::Id),
    DismissNotice,
    // Home
    SetEnabled(bool),
    DismissNonstandard,
    StopUntilFormatChanges,
    // Surround
    Global(GlobalField, f32),
    SurroundTab(Layout),
    FollowDetected(bool),
    LayoutValue(LayoutField, f32),
    SpeakerView(SpeakerView),
    SpeakerSelect(Option<SpeakerPick>),
    /// Dragging a speaker to (azimuth°, metres): shown, not yet saved.
    SpeakerDrag(SpeakerPick, f32, f32),
    /// Let go: save where it was dragged.
    SpeakerDrop,
    /// The selected speaker's height (degrees) / distance (metres).
    SpeakerHeight(f32),
    SpeakerDistance(f32),
    /// The selected speaker back to its usual place.
    SpeakerResetOne,
    /// Every speaker of the current set back to its usual place.
    SpeakerResetAll,
    ResetLayout,
    ResetAllLayouts,
    /// The Surround screen's global sliders back to their defaults.
    ResetGlobal,
    /// Surround screen: edit the main settings (`None`) or a profile.
    EditTarget(Option<String>),
    // Mixer (keyed by app id)
    MixVolume(String, f32),
    MixProfile(String, ProfileChoice),
    MixPassthrough(String, bool),
    MixMonitor(String, MonitorChoice),
    MixBypass(String, BypassPart, bool),
    // Screens (monitor arrangement)
    MonitorSelect(Option<String>),
    /// Canvas drag: monitor id and its new top-left (screen pixels).
    MonitorMoved(String, f32, f32),
    MonitorFront(String),
    MonitorSpread(f32),
    MonitorsEnabled(bool),
    MonitorAdd,
    MonitorRemove(String),
    /// Remove every saved screen that isn't connected now.
    MonitorRemoveDisconnected,
    /// Keep a connected screen out of the arrangement (and show it again).
    MonitorHide(String),
    MonitorShow(String),
    MonitorSize(String, f32, f32),
    MonitorsReset,
    /// Circle drag: a monitor's direction (degrees, + = left) and distance.
    MonitorAround(String, f32, f32),
    MonitorDiagonal(String, f32),
    /// Farther screens quieter: on/off and how strongly (0–2, 1 = natural).
    MonitorDistanceLossEnabled(bool),
    MonitorDistanceLoss(f32),
    /// Back to the flat arrangement (one monitor, or all with `None`).
    MonitorAroundClear(Option<String>),
    // Per-app notices
    DismissAppIssue(String, AppIssue),
    StopAppUntilFormatChanges(String),
    // Profiles
    ProfileSelect(usize),
    ProfileNew,
    ProfileDuplicate,
    ProfileDelete,
    ProfileRenameInput(String),
    ProfileRename,
    ProfileEq(Option<usize>),
    ProfileDynamic(Option<PresetKind>),
    ProfileEditSliders,
    CategoryProfile(Category, String),
    // EQ
    EqSelect(usize),
    EqActive(Option<usize>),
    EqNew,
    EqDuplicate,
    EqDelete,
    EqRenameInput(String),
    EqRename,
    EqPreamp(f32),
    EqAutoPreamp,
    BandType(usize, BandType),
    BandFreqPos(usize, f32),
    BandGain(usize, f32),
    BandQ(usize, f32),
    BandEnabled(usize, bool),
    BandAdd,
    BandRemove(usize),
    HeadphoneClear,
    // Dynamic
    DynTab(PresetKind),
    DynIntensity(f32),
    DynSpeed(f32),
    /// Open (or close, `None`) an app's info view.
    AppInfo(Option<String>),
    DynValue(usize, DynField, f32),
    DynDirection(usize, DynamicDirection),
    DynEnabled(usize, bool),
    DynAdd,
    DynResetAll,
    DynRemove(usize),
    DynReset,
    ManualPreset(Option<PresetKind>),
    // Auto mode
    AutoEnabled(bool),
    PriorityUp(usize),
    Fallback(Fallback),
    OverrideInput(String),
    AddOverride(String, Category),
    RemoveOverride(usize),
    AppsPolled(Vec<PlayingApp>),
    // Device
    OutputMode(OutputMode),
    SpeakerLayout(String),
    VirtualizeMissing(bool),
    Output(OutputChoice),
    Latency(LatencyMode),
    Hrtf(HrtfSetting),
    PreventUpmix(bool),
    /// Give mono the full surround treatment (main settings, all apps).
    ProcessMono(bool),
    UpmixApplied(Result<bool, String>),
    RestartSoundServer,
    SoundServerRestarted(Result<(), String>),
    DismissRestart,
    MakeDefaultOutput,
    RefreshOutputs,
    CaptureDevice(String),
    DirectSet(String, bool),
    DriverInstall,
    DriverInstalled(Result<platform::DriverInstall, String>),
    DirectDone(Result<(), String>),
    WindowsMode(presets::WindowsMode),
    OpenSoundSettings,
    RestartAudio,
    // Settings / files
    StartAtLogin(bool),
    PickFile(FilePurpose),
    FilePicked(FilePurpose, Option<PathBuf>),
    ImportConfirm,
    ImportCancel,
    ResetAll,
    Quit,
    /// Updates: look now (button, or the periodic check).
    UpdateCheck {
        manual: bool,
    },
    UpdateChecked {
        manual: bool,
        result: Result<update::Manifest, String>,
    },
    UpdateStart,
    UpdateInstalled(Result<update::install::Cutover, String>),
    UpdateAuto(bool),
    UpdateCopyCommand,
    UpdateOpenPage,
}

pub struct App {
    pub screen: Screen,
    pub settings: Settings,
    /// Settings last sent to the audio engine.
    applied: Settings,
    pub status: StatusSnapshot,
    running: Option<Running>,
    pub outputs: Vec<OutputChoice>,
    /// The device apps play to.
    pub virtual_device: platform::VirtualDevice,
    /// OS the Device screen describes (the build's OS; tests override it).
    pub os: platform::Os,
    /// Windows: candidate virtual cables (and other playback devices).
    pub cables: Vec<String>,
    /// Windows Direct mode: playback devices and our state on them.
    pub direct_endpoints: Vec<platform::DirectEndpoint>,
    pub direct_busy: bool,
    direct_revision: u64,
    direct_written: Option<(Settings, Option<PresetKind>)>,
    pub playing: Vec<PlayingApp>,
    pub decision: Option<Decision>,
    /// Dynamic preset currently in use (from Auto mode or manual choice).
    pub active_preset: Option<PresetKind>,
    pub known: KnownApps,
    pub surround_tab: Layout,
    pub follow_detected: bool,
    pub eq_selected: usize,
    pub rename_buffer: String,
    pub dyn_tab: PresetKind,
    /// Profile the Surround screen edits (`None` = main settings).
    pub editing: Option<String>,
    pub profile_selected: usize,
    pub profile_name_buffer: String,
    /// Apps that played through Open Surround since launch.
    pub mixer_rows: Vec<mixer::MixerRow>,
    /// The app whose info view fills the window (its mixer id), and its
    /// live figures: what each stage does, and the spectrum before and
    /// after the dynamic EQ (dB per band, smoothed for reading).
    pub info: Option<String>,
    pub insight: runtime::InsightSnapshot,
    pub info_settings: Option<presets::Settings>,
    pub spectrum_before: Vec<f32>,
    pub spectrum_after: Vec<f32>,
    /// Why per-app mixing is unavailable in the current mode, if it is.
    pub mixer_note: Option<String>,
    /// Screen and window detection (None in previews / unsupported OS).
    windows: Option<std::sync::Arc<platform::Windows>>,
    pub window_status: platform::WindowStatus,
    /// Screens connected right now.
    pub detected: Vec<platform::DetectedScreen>,
    pub monitor_selected: Option<String>,
    /// Speaker placement: which speakers the canvas shows (surround-speaker
    /// mode has two sets), the selected one, and one being dragged (saved
    /// when let go, so dragging doesn't rebuild the sound every move).
    pub speaker_view: SpeakerView,
    pub speaker_selected: Option<SpeakerPick>,
    pub speaker_preview: Option<(SpeakerPick, renderers::SpeakerSpot)>,
    pub override_input: String,
    pub notice: Option<Notice>,
    /// The upmix setting was written but needs a sound-server restart.
    pub restart_pending: bool,
    pub restarting: bool,
    pub import_preview: Option<PresetFile>,
    pub nonstandard_dismissed: bool,
    /// Per-app mixing is running (errors are shown per app).
    pub per_app: bool,
    /// Per-app notices dismissed until the condition ends.
    pub dismissed_issues: std::collections::HashSet<(String, AppIssue)>,
    pub upmix_prevented: bool,
    pub autostart_enabled: bool,
    store: Option<Store>,
    dirty_since: Option<Instant>,
    ticks: u64,
    window: Option<window::Id>,
    tray_queue: TrayQueue,
    tray: Option<Tray>,
    polling_apps: bool,
    pub update: UpdateUi,
}

/// The Updates section's state.
#[derive(Debug)]
pub struct UpdateUi {
    pub kind: update::InstallKind,
    pub state: UpdateState,
    /// Newest release seen (kept while installing, for its notes).
    pub newest: Option<update::Manifest>,
    pub last_check: Option<Instant>,
    /// Bytes downloaded so far, and the file's size.
    pub done: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub total: u64,
    /// After starting the new copy: it should take over before this.
    handover_by: Option<Instant>,
}

impl Default for UpdateUi {
    fn default() -> Self {
        Self {
            kind: update::InstallKind::Unknown,
            state: UpdateState::Idle,
            newest: None,
            last_check: None,
            done: std::sync::Arc::default(),
            total: 0,
            handover_by: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    /// The new copy is starting and will take over.
    Restarting,
    Failed(String),
}

/// Run blocking work on its own thread, as a future for a `Task`.
fn background<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> impl std::future::Future<Output = T> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    let _ = std::thread::Builder::new()
        .name("opensurround-update".into())
        .spawn(move || {
            let _ = tx.send(f());
        });
    async move { rx.await.expect("update worker finished") }
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("screen", &self.screen)
            .finish_non_exhaustive()
    }
}

impl Default for App {
    fn default() -> Self {
        Self::preview(Settings::default(), StatusSnapshot::default())
    }
}

impl App {
    /// An app with no audio, store, tray or window — for tests and previews.
    pub fn preview(settings: Settings, status: StatusSnapshot) -> Self {
        let settings = settings.sanitized();
        let first_profile = settings
            .profiles
            .first()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        Self {
            screen: Screen::Home,
            applied: settings.clone(),
            active_preset: if settings.auto.enabled {
                None
            } else {
                settings.manual_preset
            },
            rename_buffer: settings
                .eq_slots
                .first()
                .map(|s| s.name.clone())
                .unwrap_or_default(),
            settings,
            status,
            running: None,
            outputs: vec![OutputChoice {
                id: None,
                label: "System default output".into(),
                channels: 2,
                sample_rate: 48_000,
            }],
            virtual_device: platform::VirtualDevice::linux(),
            os: platform::OS,
            cables: Vec::new(),
            direct_endpoints: Vec::new(),
            direct_busy: false,
            direct_revision: 0,
            direct_written: None,
            playing: Vec::new(),
            decision: None,
            known: KnownApps::builtin(),
            surround_tab: Layout::Surround51,
            follow_detected: true,
            eq_selected: 0,
            dyn_tab: PresetKind::Music,
            editing: None,
            profile_selected: 0,
            profile_name_buffer: first_profile,
            mixer_rows: Vec::new(),
            info: None,
            insight: runtime::InsightSnapshot::default(),
            info_settings: None,
            spectrum_before: Vec::new(),
            spectrum_after: Vec::new(),
            mixer_note: None,
            per_app: false,
            dismissed_issues: std::collections::HashSet::new(),
            windows: None,
            window_status: platform::WindowStatus::ManualOnly,
            detected: Vec::new(),
            monitor_selected: None,
            speaker_view: SpeakerView::Sound,
            speaker_selected: None,
            speaker_preview: None,
            override_input: String::new(),
            notice: None,
            restart_pending: false,
            restarting: false,
            import_preview: None,
            nonstandard_dismissed: false,
            upmix_prevented: false,
            autostart_enabled: false,
            store: None,
            dirty_since: None,
            ticks: 0,
            window: None,
            tray_queue: TrayQueue::default(),
            tray: None,
            polling_apps: false,
            update: UpdateUi::default(),
        }
    }

    /// Real start-up: load settings, start audio, tray and the window.
    pub fn boot() -> (Self, Task<Message>) {
        let store = Store::user();
        let settings = store.as_ref().map(Store::load).unwrap_or_default();
        let mut app = Self::preview(settings, StatusSnapshot::default());
        app.store = store;
        app.refresh_devices();
        app.upmix_prevented = platform::upmix::is_prevented();
        autostart::tidy();
        app.autostart_enabled = autostart::is_enabled();
        app.windows = platform::Windows::start();
        app.refresh_screens();
        app.update.kind = update::detect();
        if std::env::args().any(|a| a == update::install::AFTER_UPDATE) {
            // This copy just took over from the old version: tidy up what
            // it left, off the UI thread.
            let _ = std::thread::Builder::new()
                .name("opensurround-update-cleanup".into())
                .spawn(update::install::cleanup_after_update);
            app.info(format!("Updated to {}.", update::current_label()));
            app.update.state = UpdateState::UpToDate;
        }
        if !Tray::deferred() {
            app.tray = Tray::start(app.tray_queue.clone());
        }

        // Apply the owner's defaults on first run.
        if app.settings.start_at_login != app.autostart_enabled
            && autostart::set_enabled(app.settings.start_at_login).is_ok()
        {
            app.autostart_enabled = app.settings.start_at_login;
        }
        let mut tasks = Vec::new();
        if platform::upmix::supported()
            && app.settings.prevent_system_upmix
            && (!app.upmix_prevented || platform::upmix::needs_update())
        {
            tasks.push(Task::perform(
                async { platform::upmix::apply(true) },
                Message::UpmixApplied,
            ));
        }
        app.start_audio();
        let minimized = std::env::args().any(|a| a == "--minimized");
        if !minimized || (app.tray.is_none() && !Tray::deferred()) {
            tasks.push(app.open_window());
        }
        (app, Task::batch(tasks))
    }

    fn open_window(&mut self) -> Task<Message> {
        if let Some(id) = self.window {
            return window::gain_focus(id);
        }
        let (id, open) = window::open(window::Settings {
            size: iced::Size::new(1100.0, 720.0),
            min_size: Some(iced::Size::new(900.0, 600.0)),
            exit_on_close_request: false,
            ..window::Settings::default()
        });
        self.window = Some(id);
        open.discard()
    }

    fn refresh_devices(&mut self) {
        self.outputs = platform::outputs();
        self.virtual_device = platform::virtual_device(&self.settings);
        let mut cables = platform::cable_choices();
        for n in platform::all_playback_names() {
            if !cables.contains(&n) {
                cables.push(n);
            }
        }
        self.cables = cables;
        self.direct_endpoints = platform::direct_endpoints();
    }

    fn stop_audio(&mut self) {
        // Dropping stops the audio threads, then unloads the virtual sink.
        if let Some(r) = self.running.take() {
            r.shutdown();
        }
        self.per_app = false;
    }

    /// Start audio now (for tests; the app does this on boot).
    #[doc(hidden)]
    pub fn start_audio_now(&mut self) {
        self.start_audio();
    }

    /// Stop audio (for tests).
    #[doc(hidden)]
    pub fn stop_audio_now(&mut self) {
        self.stop_audio();
    }

    /// Read the mixer's rows now (the app does this on its tick while a
    /// window is open).
    #[doc(hidden)]
    pub fn refresh_mixer_rows(&mut self) {
        if let Some(m) = self.running.as_ref().and_then(Running::mixer) {
            self.mixer_rows = m.rows();
        }
    }

    fn start_audio(&mut self) {
        self.stop_audio();
        match platform::start(&self.settings, self.active_preset) {
            Ok(r) => {
                if let Some(w) = &r.warning {
                    self.notice = Some(Notice {
                        kind: NoticeKind::Info,
                        text: w.clone(),
                    });
                }
                self.mixer_note = r
                    .mixer()
                    .is_none()
                    .then(|| platform::mixer_unavailable(&self.settings));
                // Per-app mixing: problems are shown for each app.
                self.per_app = r.mixer().is_some();
                if let Some(m) = r.mixer() {
                    self.mixer_rows = m.rows();
                }
                self.running = Some(r);
                self.applied = self.settings.clone();
            }
            Err(e) => {
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: format!("Could not start audio: {e}"),
                });
            }
        }
    }

    pub fn title(&self, _id: window::Id) -> String {
        APP_NAME.into()
    }

    pub fn theme(&self, _id: window::Id) -> Theme {
        Theme::Dark
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            // Meters need 10 updates a second while a window shows them;
            // in the tray, a slow tick is plenty (saves CPU and wake-ups).
            // The info view's moving pictures want ~20 a second.
            iced::time::every(Duration::from_millis(match (&self.window, &self.info) {
                (Some(_), Some(_)) => 50,
                (Some(_), None) => 100,
                _ => 500,
            }))
            .map(|_| Message::Tick),
            window::close_requests().map(Message::CloseRequested),
            window::close_events().map(Message::WindowClosed),
        ])
    }

    pub fn view_window(&self, _id: window::Id) -> Element<'_, Message> {
        self.view()
    }

    pub fn view(&self) -> Element<'_, Message> {
        ui::view(self)
    }

    /// The layout whose sliders the Surround screen shows.
    pub fn surround_layout(&self) -> Layout {
        if self.follow_detected {
            self.status.layout.unwrap_or(self.surround_tab)
        } else {
            self.surround_tab
        }
    }

    /// Pick up connected screens and the tracking status.
    fn refresh_screens(&mut self) {
        let Some(w) = &self.windows else { return };
        self.window_status = w.status();
        let detected = w.screens();
        if detected != self.detected {
            self.detected = detected;
            let (changed, renamed) =
                platform::merge_screens_renaming(&mut self.settings.monitors, &self.detected);
            for (old, new) in renamed {
                self.retarget_monitor(&old, Some(&new));
            }
            if changed {
                self.changed();
            }
        }
    }

    /// Forget saved screen `id`: apps placed on it go back to automatic.
    fn drop_monitor(&mut self, id: &str) {
        let l = &mut self.settings.monitors;
        l.monitors.retain(|m| m.id != id);
        if l.front.as_deref() == Some(id) {
            l.front = l.monitors.first().map(|m| m.id.clone());
        }
        self.retarget_monitor(id, None);
        if self.monitor_selected.as_deref() == Some(id) {
            self.monitor_selected = None;
        }
    }

    /// Apps placed on screen `old` follow it to `new` (or go back to
    /// automatic placement).
    fn retarget_monitor(&mut self, old: &str, new: Option<&str>) {
        let to = new.map_or(MonitorChoice::Auto, |n| {
            MonitorChoice::Monitor(n.to_owned())
        });
        let mut moved = false;
        for m in self.settings.app_mix.values_mut() {
            if m.monitor == MonitorChoice::Monitor(old.to_owned()) {
                m.monitor = to.clone();
                moved = true;
            }
        }
        if moved {
            self.changed();
        }
        if self.monitor_selected.as_deref() == Some(old) {
            self.monitor_selected = new.map(str::to_owned);
        }
    }

    fn editing_profile_mut(&mut self) -> Option<&mut Profile> {
        let name = self.editing.clone()?;
        self.settings.profiles.iter_mut().find(|p| p.name == name)
    }

    /// The profile the Surround screen edits, if not the main settings.
    pub fn editing_profile(&self) -> Option<&Profile> {
        self.editing
            .as_deref()
            .and_then(|n| self.settings.profile(n))
    }

    /// Global sliders as the Surround screen shows them.
    pub fn edit_global(&self) -> GlobalParams {
        match self.editing_profile() {
            Some(p) => {
                let mut g = p.global;
                g.output_mode = self.settings.global.output_mode;
                g
            }
            None => self.settings.global,
        }
    }

    pub fn edit_layout_params(&self, l: Layout) -> LayoutParams {
        match self.editing_profile() {
            Some(p) => p
                .layouts
                .get(l.name())
                .copied()
                .unwrap_or_else(|| LayoutParams::default_for(l)),
            None => self.settings.layout_params(l),
        }
    }

    /// Where a speaker on the placement canvas is now (being dragged,
    /// placed by hand, or its usual place).
    pub fn speaker_spot(&self, pick: SpeakerPick) -> renderers::SpeakerSpot {
        use renderers::speakers::{nominal_position, positions, speaker_targets};
        if let Some((p, s)) = self.speaker_preview
            && p == pick
        {
            return s;
        }
        let usual = |pos: renderers::speakers::Position| renderers::SpeakerSpot {
            azimuth_deg: pos.azimuth_deg,
            elevation_deg: pos.elevation_deg,
            distance_m: renderers::SpeakerSpot::DEFAULT_DISTANCE_M,
        };
        match pick {
            SpeakerPick::Sound(slot) => {
                let l = self.surround_layout();
                let p = self.edit_layout_params(l);
                if let Some(s) = p.spots.get(slot).copied().flatten() {
                    return s;
                }
                // Real speakers render to standard spots; headphones and
                // stereo speakers to where the sliders put them.
                let pos = if self.settings.global.output_mode == OutputMode::SurroundSpeakers {
                    speaker_targets(&p)[slot]
                } else {
                    positions(l, &p)[slot]
                };
                usual(pos)
            }
            SpeakerPick::Real(ch) => self.settings.global.speaker_spots[ch].unwrap_or_else(|| {
                let c = layout_detect::Channel::ALL[ch];
                let mut spot = usual(nominal_position(c));
                if c == layout_detect::Channel::Lfe {
                    // Only its distance matters; drawn beside the centre.
                    spot.azimuth_deg = -15.0;
                }
                spot
            }),
        }
    }

    /// Place a speaker (`None` = back to its usual place) and save.
    fn set_speaker_spot(&mut self, pick: SpeakerPick, spot: Option<renderers::SpeakerSpot>) {
        let spot = spot.map(renderers::SpeakerSpot::clamped);
        match pick {
            SpeakerPick::Sound(slot) => {
                let l = self.surround_layout();
                let mut p = self.edit_layout_params(l);
                p.spots[slot] = spot;
                // Surround pairs that may arrive on side or back channels
                // move together.
                if let Some(twin) = renderers::speakers::twin_slot(l, slot) {
                    p.spots[twin] = spot;
                }
                self.edit_layouts().insert(l.name().into(), p.clamped());
            }
            SpeakerPick::Real(ch) => self.settings.global.speaker_spots[ch] = spot,
        }
        self.changed();
    }

    fn edit_layouts(&mut self) -> &mut std::collections::BTreeMap<String, LayoutParams> {
        let name = self.editing.clone();
        match name.and_then(|n| self.settings.profiles.iter().position(|p| p.name == n)) {
            Some(i) => &mut self.settings.profiles[i].layouts,
            None => &mut self.settings.layouts,
        }
    }

    fn edit_mix(&mut self, app: &str, f: impl FnOnce(&mut presets::mix::AppMix)) {
        let mut m = self.settings.app_mix(app);
        f(&mut m);
        self.settings.app_mix.insert(app.to_owned(), m.clamped());
        self.changed();
    }

    fn unique_profile_name(&self, base: &str) -> String {
        let base = base.trim();
        let base = if base.is_empty() || base == MAIN_PROFILE {
            "Profile"
        } else {
            base
        };
        if self.settings.profile(base).is_none() {
            return base.to_owned();
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|n| self.settings.profile(n).is_none())
            .unwrap_or_else(|| base.to_owned())
    }

    fn add_profile(&mut self, p: Profile) {
        self.settings.profiles.push(p);
        self.changed();
        let i = self.settings.profiles.len() - 1;
        let _ = self.update(Message::ProfileSelect(i));
    }

    fn rename_profile(&mut self) {
        let Some(old) = self
            .settings
            .profiles
            .get(self.profile_selected)
            .map(|p| p.name.clone())
        else {
            return;
        };
        let wanted = self.profile_name_buffer.trim().to_owned();
        if wanted == old || wanted.is_empty() {
            self.profile_name_buffer = old;
            return;
        }
        let new = self.unique_profile_name(&wanted);
        self.settings.profiles[self.profile_selected]
            .name
            .clone_from(&new);
        // Keep everything that pointed at the old name.
        for m in self.settings.app_mix.values_mut() {
            if m.profile == ProfileChoice::Named(old.clone()) {
                m.profile = ProfileChoice::Named(new.clone());
            }
        }
        let cp = &mut self.settings.category_profiles;
        for n in [&mut cp.music, &mut cp.game, &mut cp.movie] {
            if *n == old {
                n.clone_from(&new);
            }
        }
        if self.editing.as_deref() == Some(old.as_str()) {
            self.editing = Some(new.clone());
        }
        self.profile_name_buffer = new;
        self.changed();
    }

    fn changed(&mut self) {
        self.dirty_since = Some(Instant::now());
        self.sync_audio();
    }

    /// Send whatever changed since the last sync to the audio engine.
    fn sync_audio(&mut self) {
        let Some(running) = &mut self.running else {
            self.applied = self.settings.clone();
            return;
        };
        if platform::needs_restart(&self.applied, &self.settings) {
            self.start_audio();
            return;
        }
        if let Some(m) = running.mixer() {
            m.apply(&self.settings);
            self.applied = self.settings.clone();
            return;
        }
        let Some(ctl) = running.single() else { return };
        let (new, old) = (&self.settings, &self.applied);
        if new.global != old.global && ctl.set_global(new.global).is_err() {
            self.start_audio();
            return;
        }
        for l in Layout::ALL {
            let p = new.layout_params(l);
            if p != old.layout_params(l) {
                let _ = ctl.set_layout(l, p);
            }
        }
        if new.hrtf != old.hrtf {
            let rate = self.status.sample_rate.max(8_000) as f32;
            let (h, warn) = platform::load_hrtf(&new.hrtf, rate);
            let _ = ctl.set_hrtf(h);
            if let Some(w) = warn {
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: w,
                });
            }
        }
        if new.enabled != old.enabled {
            let _ = ctl.set_enabled(new.enabled);
        }
        let eq_now = platform::eq_settings(new, self.active_preset);
        let eq_before = platform::eq_settings(old, self.active_preset);
        if eq_now != eq_before {
            let _ = ctl.set_eq(eq_now);
        }
        self.applied = self.settings.clone();
    }

    fn set_preset(&mut self, preset: Option<PresetKind>) {
        if preset != self.active_preset {
            self.active_preset = preset;
            if let Some(c) = self.running.as_mut().and_then(|r| r.single()) {
                let _ = c.set_eq(platform::eq_settings(&self.settings, preset));
            }
        }
    }

    fn info(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice {
            kind: NoticeKind::Info,
            text: text.into(),
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice {
            kind: NoticeKind::Error,
            text: text.into(),
        });
    }

    fn current_eq_mut(&mut self) -> Option<&mut NamedEq> {
        self.settings.eq_slots.get_mut(self.eq_selected)
    }

    fn dyn_mut(&mut self) -> &mut DynamicPreset {
        let kind = self.dyn_tab;
        let idx = self
            .settings
            .dynamic_presets
            .iter()
            .position(|p| p.kind == kind)
            .expect("sanitized settings hold every preset");
        &mut self.settings.dynamic_presets[idx]
    }

    fn save_now(&mut self) {
        if let Some(store) = &self.store
            && let Err(e) = store.save(&self.settings)
        {
            self.error(format!("Could not save settings: {e}"));
        }
        self.dirty_since = None;
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Navigate(s) => self.screen = s,
            Message::Tick => return self.tick(),
            Message::CloseRequested(id) => {
                if self.tray.is_some() {
                    self.window = None;
                    return window::close(id);
                }
                return self.quit();
            }
            Message::WindowClosed(id) => {
                if self.window == Some(id) {
                    self.window = None;
                }
                if self.tray.is_none() {
                    return self.quit();
                }
            }
            Message::DismissNotice => self.notice = None,
            Message::SetEnabled(e) => {
                self.settings.enabled = e;
                self.changed();
            }
            Message::DismissNonstandard => self.nonstandard_dismissed = true,
            Message::DismissAppIssue(id, issue) => {
                self.dismissed_issues.insert((id, issue));
            }
            Message::StopAppUntilFormatChanges(id) => {
                self.dismissed_issues
                    .insert((id.clone(), AppIssue::Nonstandard));
                if let Some(m) = self.running.as_ref().and_then(Running::mixer) {
                    m.stop_until_format_changes(&id);
                }
            }
            Message::StopUntilFormatChanges => {
                self.nonstandard_dismissed = true;
                if let Some(c) = self.running.as_mut().and_then(|r| r.single()) {
                    let _ = c.stop_until_format_changes();
                }
            }
            Message::ProcessMono(on) => {
                self.settings.global.process_mono = on;
                self.changed();
            }
            Message::Global(f, v) => {
                if let Some(p) = self.editing_profile_mut() {
                    f.set(&mut p.global, v);
                } else {
                    f.set(&mut self.settings.global, v);
                }
                self.changed();
            }
            Message::EditTarget(t) => {
                self.editing = t.filter(|n| self.settings.profile(n).is_some());
            }
            Message::MixVolume(id, v) => {
                self.edit_mix(&id, |m| m.volume = v.clamp(0.0, 1.0));
            }
            Message::MixProfile(id, c) => self.edit_mix(&id, |m| m.profile = c),
            Message::MixPassthrough(id, on) => self.edit_mix(&id, |m| m.passthrough = on),
            Message::MixMonitor(id, c) => self.edit_mix(&id, |m| m.monitor = c),
            Message::MixBypass(id, part, on) => self.edit_mix(&id, |m| part.set(&mut m.bypass, on)),
            Message::MonitorSelect(id) => self.monitor_selected = id,
            Message::MonitorMoved(id, x, y) => {
                if let Some(m) = self
                    .settings
                    .monitors
                    .monitors
                    .iter_mut()
                    .find(|m| m.id == id)
                {
                    m.x = x.round();
                    m.y = y.round();
                    self.monitor_selected = Some(id);
                    self.changed();
                }
            }
            Message::MonitorFront(id) => {
                self.settings.monitors.front = Some(id);
                self.changed();
            }
            Message::MonitorSpread(v) => {
                self.settings.monitors.spread_deg = v;
                self.settings.monitors = self.settings.monitors.clone().clamped();
                self.changed();
            }
            Message::MonitorsEnabled(on) => {
                self.settings.monitors.enabled = on;
                self.changed();
            }
            Message::MonitorAdd => {
                let ms = &self.settings.monitors.monitors;
                let n = (1..)
                    .find(|n| !ms.iter().any(|m| m.id == format!("manual-{n}")))
                    .unwrap_or(1);
                let right = ms.iter().map(|m| m.x + m.width).fold(0.0f32, f32::max);
                let id = format!("manual-{n}");
                self.settings
                    .monitors
                    .monitors
                    .push(presets::mix::MonitorPos {
                        id: id.clone(),
                        name: format!("Screen {}", ms.len() + 1),
                        x: right,
                        y: 0.0,
                        width: 1920.0,
                        height: 1080.0,
                        around: None,
                        diagonal_in: presets::mix::DEFAULT_DIAGONAL_IN,
                    });
                if self.settings.monitors.front.is_none() {
                    self.settings.monitors.front = Some(id.clone());
                }
                self.monitor_selected = Some(id);
                self.changed();
            }
            Message::MonitorRemove(id) => {
                self.drop_monitor(&id);
                self.changed();
            }
            Message::MonitorRemoveDisconnected => {
                let gone: Vec<String> = self
                    .settings
                    .monitors
                    .monitors
                    .iter()
                    .filter(|m| !self.detected.iter().any(|d| d.id == m.id))
                    .map(|m| m.id.clone())
                    .collect();
                for id in &gone {
                    self.drop_monitor(id);
                }
                if !gone.is_empty() {
                    self.changed();
                }
            }
            Message::MonitorHide(id) => {
                let name = self
                    .settings
                    .monitors
                    .monitors
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| id.clone());
                self.drop_monitor(&id);
                let l = &mut self.settings.monitors;
                if !l.hidden.iter().any(|h| h.id == id) {
                    l.hidden.push(presets::mix::HiddenMonitor { id, name });
                }
                self.changed();
            }
            Message::MonitorShow(id) => {
                self.settings.monitors.hidden.retain(|h| h.id != id);
                let _ =
                    platform::merge_screens_renaming(&mut self.settings.monitors, &self.detected);
                self.changed();
            }
            Message::MonitorSize(id, w, h) => {
                if let Some(m) = self
                    .settings
                    .monitors
                    .monitors
                    .iter_mut()
                    .find(|m| m.id == id)
                {
                    m.width = w;
                    m.height = h;
                    self.changed();
                }
            }
            Message::MonitorAround(id, az, d) => {
                let front = self.settings.monitors.front_monitor().map(|f| f.id.clone());
                if let Some(m) = self
                    .settings
                    .monitors
                    .monitors
                    .iter_mut()
                    .find(|m| m.id == id)
                {
                    // The front screen is straight ahead by definition; only
                    // its distance moves.
                    let az = if front.as_deref() == Some(id.as_str()) {
                        0.0
                    } else {
                        az.round()
                    };
                    m.around = Some(
                        presets::mix::Around {
                            azimuth_deg: az,
                            distance_m: (d * 20.0).round() / 20.0,
                        }
                        .clamped(),
                    );
                    self.monitor_selected = Some(id);
                    self.changed();
                }
            }
            Message::MonitorDiagonal(id, inches) => {
                if let Some(m) = self
                    .settings
                    .monitors
                    .monitors
                    .iter_mut()
                    .find(|m| m.id == id)
                {
                    m.diagonal_in = inches.clamp(10.0, 120.0);
                    self.changed();
                }
            }
            Message::MonitorDistanceLossEnabled(on) => {
                self.settings.monitors.distance_loss_enabled = on;
                self.changed();
            }
            Message::MonitorDistanceLoss(v) => {
                self.settings.monitors.distance_loss = v;
                self.settings.monitors = self.settings.monitors.clone().clamped();
                self.changed();
            }
            Message::MonitorAroundClear(id) => {
                for m in &mut self.settings.monitors.monitors {
                    if id.as_ref().is_none_or(|i| *i == m.id) {
                        m.around = None;
                    }
                }
                self.changed();
            }
            Message::MonitorsReset => {
                let l = &mut self.settings.monitors;
                for d in &self.detected {
                    if let Some(m) = l.monitors.iter_mut().find(|m| m.id == d.id) {
                        m.x = d.x;
                        m.y = d.y;
                    }
                }
                if let Some(p) = self.detected.iter().find(|d| d.primary) {
                    l.front = Some(p.id.clone());
                }
                self.changed();
            }
            Message::ProfileSelect(i) => {
                self.profile_selected = i.min(self.settings.profiles.len().saturating_sub(1));
                self.profile_name_buffer = self
                    .settings
                    .profiles
                    .get(self.profile_selected)
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
            }
            Message::ProfileNew => {
                let name = self.unique_profile_name("New profile");
                let p = Profile::from_main(&self.settings, &name, self.settings.manual_preset);
                self.add_profile(p);
            }
            Message::ProfileDuplicate => {
                if let Some(mut p) = self.settings.profiles.get(self.profile_selected).cloned() {
                    p.name = self.unique_profile_name(&format!("{} copy", p.name));
                    self.add_profile(p);
                }
            }
            Message::ProfileDelete => {
                if self.profile_selected < self.settings.profiles.len() {
                    let gone = self.settings.profiles.remove(self.profile_selected);
                    if self.editing.as_deref() == Some(gone.name.as_str()) {
                        self.editing = None;
                    }
                    return self.update(Message::ProfileSelect(self.profile_selected));
                }
            }
            Message::ProfileRenameInput(t) => self.profile_name_buffer = t,
            Message::ProfileRename => self.rename_profile(),
            Message::ProfileEq(slot) => {
                if let Some(p) = self.settings.profiles.get_mut(self.profile_selected) {
                    p.eq_slot = slot;
                    self.changed();
                }
            }
            Message::ProfileDynamic(k) => {
                if let Some(p) = self.settings.profiles.get_mut(self.profile_selected) {
                    p.dynamic = k;
                    self.changed();
                }
            }
            Message::ProfileEditSliders => {
                self.editing = self
                    .settings
                    .profiles
                    .get(self.profile_selected)
                    .map(|p| p.name.clone());
                self.screen = Screen::Surround;
            }
            Message::CategoryProfile(c, name) => {
                let cp = &mut self.settings.category_profiles;
                match c {
                    Category::Music => cp.music = name,
                    Category::Game => cp.game = name,
                    Category::Movie => cp.movie = name,
                    Category::Ignore => {}
                }
                self.changed();
            }
            Message::SurroundTab(l) => {
                self.surround_tab = l;
                self.follow_detected = false;
            }
            Message::FollowDetected(on) => {
                self.follow_detected = on;
                if !on {
                    self.surround_tab = self.status.layout.unwrap_or(self.surround_tab);
                }
            }
            Message::LayoutValue(f, v) => {
                let l = self.surround_layout();
                let mut p = self.edit_layout_params(l);
                fields::layout_set(&mut p, f, v);
                self.edit_layouts().insert(l.name().into(), p.clamped());
                self.changed();
            }
            Message::SpeakerView(v) => {
                self.speaker_view = v;
                self.speaker_selected = None;
                self.speaker_preview = None;
            }
            Message::SpeakerSelect(pick) => self.speaker_selected = pick,
            Message::SpeakerDrag(pick, az, d) => {
                let mut spot = self.speaker_spot(pick);
                spot.azimuth_deg = az.round();
                spot.distance_m = (d * 20.0).round() / 20.0;
                self.speaker_selected = Some(pick);
                self.speaker_preview = Some((pick, spot.clamped()));
            }
            Message::SpeakerDrop => {
                if let Some((pick, spot)) = self.speaker_preview.take() {
                    self.set_speaker_spot(pick, Some(spot));
                }
            }
            Message::SpeakerHeight(el) => {
                if let Some(pick) = self.speaker_selected {
                    let mut spot = self.speaker_spot(pick);
                    spot.elevation_deg = el.round();
                    self.set_speaker_spot(pick, Some(spot));
                }
            }
            Message::SpeakerDistance(d) => {
                if let Some(pick) = self.speaker_selected {
                    let mut spot = self.speaker_spot(pick);
                    spot.distance_m = (d * 20.0).round() / 20.0;
                    self.set_speaker_spot(pick, Some(spot));
                }
            }
            Message::SpeakerResetOne => {
                if let Some(pick) = self.speaker_selected {
                    self.set_speaker_spot(pick, None);
                }
            }
            Message::SpeakerResetAll => {
                match self.speaker_view {
                    SpeakerView::Sound => {
                        let l = self.surround_layout();
                        let mut p = self.edit_layout_params(l);
                        p.spots = Default::default();
                        self.edit_layouts().insert(l.name().into(), p);
                    }
                    SpeakerView::Real => self.settings.global.speaker_spots = [None; 12],
                }
                self.speaker_preview = None;
                self.changed();
            }
            Message::ResetAllLayouts => {
                let layouts = self.edit_layouts();
                for l in Layout::ALL {
                    layouts.insert(l.name().into(), LayoutParams::default_for(l));
                }
                self.changed();
            }
            Message::ResetGlobal => {
                // The sliders the screen shows; the output mode, speakers
                // and (in a profile) bass management stay as they are.
                let defaults = renderers::GlobalParams::default();
                let editing = self.editing_profile().is_some();
                let mode = self.settings.global.output_mode;
                let g = match self.editing_profile_mut() {
                    Some(p) => &mut p.global,
                    None => &mut self.settings.global,
                };
                for f in GlobalField::for_mode(mode) {
                    if editing && *f == GlobalField::BassCrossover {
                        continue;
                    }
                    f.set(g, f.get(&defaults));
                }
                self.changed();
            }
            Message::ResetLayout => {
                let l = self.surround_layout();
                self.edit_layouts()
                    .insert(l.name().into(), LayoutParams::default_for(l));
                self.changed();
            }
            Message::EqSelect(i) => {
                self.eq_selected = i.min(self.settings.eq_slots.len().saturating_sub(1));
                self.rename_buffer = self
                    .settings
                    .eq_slots
                    .get(self.eq_selected)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
            }
            Message::EqActive(i) => {
                self.settings.active_eq_slot = i;
                self.changed();
            }
            Message::EqNew => {
                let n = self.settings.eq_slots.len() + 1;
                self.settings.eq_slots.push(NamedEq {
                    name: format!("EQ {n}"),
                    eq: eq::ParametricEq::default(),
                });
                self.eq_selected = self.settings.eq_slots.len() - 1;
                self.rename_buffer = format!("EQ {n}");
                self.changed();
            }
            Message::EqDuplicate => {
                if let Some(s) = self.settings.eq_slots.get(self.eq_selected).cloned() {
                    let name = format!("{} copy", s.name);
                    self.settings.eq_slots.push(NamedEq {
                        name: name.clone(),
                        eq: s.eq,
                    });
                    self.eq_selected = self.settings.eq_slots.len() - 1;
                    self.rename_buffer = name;
                    self.changed();
                }
            }
            Message::EqDelete => {
                if self.eq_selected < self.settings.eq_slots.len() {
                    self.settings.eq_slots.remove(self.eq_selected);
                    self.settings.active_eq_slot = match self.settings.active_eq_slot {
                        Some(a) if a == self.eq_selected => None,
                        Some(a) if a > self.eq_selected => Some(a - 1),
                        other => other,
                    };
                    self.eq_selected = self.eq_selected.saturating_sub(1);
                    self.rename_buffer = self
                        .settings
                        .eq_slots
                        .get(self.eq_selected)
                        .map(|s| s.name.clone())
                        .unwrap_or_default();
                    self.changed();
                }
            }
            Message::EqRenameInput(s) => self.rename_buffer = s.chars().take(60).collect(),
            Message::EqRename => {
                let name = self.rename_buffer.trim().to_owned();
                if !name.is_empty()
                    && let Some(s) = self.current_eq_mut()
                {
                    s.name = name;
                    self.changed();
                }
            }
            Message::EqPreamp(v) => {
                if let Some(s) = self.current_eq_mut() {
                    s.eq.preamp_db = v;
                    self.changed();
                }
            }
            Message::EqAutoPreamp => {
                if let Some(s) = self.current_eq_mut() {
                    let without = eq::ParametricEq {
                        preamp_db: 0.0,
                        bands: s.eq.bands.clone(),
                    };
                    s.eq.preamp_db = -without.peak_gain_db(48_000.0).max(0.0);
                    self.changed();
                }
            }
            Message::BandType(i, t) => self.edit_band(i, |b| b.kind = t),
            Message::BandFreqPos(i, p) => self.edit_band(i, |b| b.freq_hz = fields::pos_to_freq(p)),
            Message::BandGain(i, g) => self.edit_band(i, |b| b.gain_db = g),
            Message::BandQ(i, q) => self.edit_band(i, |b| b.q = q),
            Message::BandEnabled(i, e) => self.edit_band(i, |b| b.enabled = e),
            Message::BandAdd => {
                if let Some(s) = self.current_eq_mut()
                    && s.eq.bands.len() < eq::MAX_BANDS
                {
                    s.eq.bands.push(Band::new(BandType::Peak, 1000.0, 0.0, 1.0));
                    self.changed();
                }
            }
            Message::BandRemove(i) => {
                if let Some(s) = self.current_eq_mut()
                    && i < s.eq.bands.len()
                {
                    s.eq.bands.remove(i);
                    self.changed();
                }
            }
            Message::HeadphoneClear => {
                self.settings.headphone_correction = None;
                self.changed();
            }
            Message::DynTab(k) => self.dyn_tab = k,
            Message::DynIntensity(v) => {
                self.dyn_mut().intensity = v;
                self.changed();
            }
            Message::DynSpeed(v) => {
                self.dyn_mut().change_speed = v;
                self.changed();
            }
            Message::AppInfo(id) => {
                self.info = id;
                self.insight = runtime::InsightSnapshot::default();
                self.spectrum_before.clear();
                self.spectrum_after.clear();
                self.info_settings = None;
                self.refresh_info();
            }
            Message::DynValue(i, f, v) => self.edit_dyn(i, |b| match f {
                DynField::Freq => b.freq_hz = fields::pos_to_freq(v),
                DynField::Q => b.q = v,
                DynField::Threshold => b.threshold_db = v,
                DynField::Ratio => b.ratio = v,
                DynField::Attack => b.attack_ms = v,
                DynField::Release => b.release_ms = v,
                DynField::Max => b.max_db = v,
            }),
            Message::DynDirection(i, d) => self.edit_dyn(i, |b| b.direction = d),
            Message::DynEnabled(i, e) => self.edit_dyn(i, |b| b.enabled = e),
            Message::DynAdd => {
                let p = self.dyn_mut();
                if p.bands.len() < eq::dynamic::MAX_DYNAMIC_BANDS {
                    p.bands.push(DynamicBand::new(
                        1000.0,
                        1.0,
                        -30.0,
                        2.0,
                        10.0,
                        200.0,
                        3.0,
                        DynamicDirection::BoostBelow,
                    ));
                    self.changed();
                }
            }
            Message::DynRemove(i) => {
                let p = self.dyn_mut();
                if i < p.bands.len() {
                    p.bands.remove(i);
                    self.changed();
                }
            }
            Message::DynResetAll => {
                for p in &mut self.settings.dynamic_presets {
                    *p = DynamicPreset::default_for(p.kind);
                }
                self.changed();
            }
            Message::DynReset => {
                let k = self.dyn_tab;
                *self.dyn_mut() = DynamicPreset::default_for(k);
                self.changed();
            }
            Message::ManualPreset(p) => {
                self.settings.manual_preset = p;
                if !self.settings.auto.enabled {
                    self.set_preset(p);
                }
                self.changed();
            }
            Message::AutoEnabled(on) => {
                self.settings.auto.enabled = on;
                if !on {
                    self.decision = None;
                    self.set_preset(self.settings.manual_preset);
                }
                self.changed();
            }
            Message::PriorityUp(i) => {
                if (1..3).contains(&i) {
                    self.settings.auto.priority.swap(i, i - 1);
                    self.changed();
                }
            }
            Message::Fallback(f) => {
                self.settings.auto.fallback = f;
                self.changed();
            }
            Message::OverrideInput(s) => self.override_input = s.chars().take(120).collect(),
            Message::AddOverride(app, category) => {
                let app = app.trim().to_owned();
                if !app.is_empty() {
                    let o = &mut self.settings.auto.overrides;
                    o.retain(|x| !x.app.eq_ignore_ascii_case(&app));
                    o.push(AppOverride { app, category });
                    self.override_input.clear();
                    self.changed();
                    self.redecide();
                }
            }
            Message::RemoveOverride(i) => {
                if i < self.settings.auto.overrides.len() {
                    self.settings.auto.overrides.remove(i);
                    self.changed();
                    self.redecide();
                }
            }
            Message::AppsPolled(apps) => {
                self.polling_apps = false;
                self.playing = apps;
                self.redecide();
            }
            Message::OutputMode(m) => {
                self.settings.global.output_mode = m;
                self.changed();
            }
            Message::VirtualizeMissing(v) => {
                self.settings.global.virtualize_missing = v;
                self.changed();
            }
            Message::SpeakerLayout(l) => {
                self.settings.speaker_layout = l;
                self.changed();
            }
            Message::Output(o) => {
                self.settings.output_device = o.id;
                self.changed();
            }
            Message::Latency(l) => {
                self.settings.latency = l;
                self.changed();
            }
            Message::Hrtf(h) => {
                self.settings.hrtf = h;
                self.changed();
            }
            Message::PreventUpmix(on) => {
                self.settings.prevent_system_upmix = on;
                self.dirty_since = Some(Instant::now());
                return Task::perform(
                    async move { platform::upmix::apply(on) },
                    Message::UpmixApplied,
                );
            }
            Message::UpmixApplied(r) => match r {
                Ok(changed) => {
                    self.upmix_prevented = platform::upmix::is_prevented();
                    if changed {
                        self.restart_pending = true;
                    }
                }
                Err(e) => self.error(format!("Could not change the upmix setting: {e}")),
            },
            Message::RestartSoundServer => {
                self.restarting = true;
                // Release our stream and virtual sink first so the server can stop cleanly.
                self.stop_audio();
                return Task::perform(
                    async { platform::restart_sound_server() },
                    Message::SoundServerRestarted,
                );
            }
            Message::SoundServerRestarted(r) => {
                self.restarting = false;
                self.restart_pending = false;
                match r {
                    Ok(()) => self.info("Sound server restarted. Upmix setting applied."),
                    Err(e) => self.error(format!("Could not restart the sound server: {e}")),
                }
                self.refresh_devices();
                self.start_audio();
            }
            Message::DismissRestart => self.restart_pending = false,
            Message::MakeDefaultOutput =>
            {
                #[cfg(pulse_backend)]
                if let Some(r) = &self.running {
                    match r.sink.make_default() {
                        Ok(()) => self.info("Open Surround is now the default output."),
                        Err(e) => self.error(e.to_string()),
                    }
                }
            }
            Message::RefreshOutputs => self.refresh_devices(),
            Message::CaptureDevice(name) => {
                self.settings.capture_device = Some(name);
                self.changed();
                self.refresh_devices();
            }
            Message::WindowsMode(m) => {
                self.settings.windows_mode = m;
                self.changed();
                self.refresh_devices();
            }
            Message::DirectSet(id, on) => {
                self.direct_busy = true;
                return Task::perform(
                    async move { platform::direct_set(&id, on) },
                    Message::DirectDone,
                );
            }
            Message::DriverInstall => {
                self.direct_busy = true;
                return Task::perform(
                    async { platform::driver_install() },
                    Message::DriverInstalled,
                );
            }
            Message::DriverInstalled(r) => {
                self.direct_busy = false;
                match r {
                    Ok(platform::DriverInstall::Installed) => {
                        self.info("Driver installed. Make \"Open Surround (Advanced)\" the default output in Sound settings.");
                    }
                    Ok(platform::DriverInstall::RestartNeeded) => {
                        self.info("Test signing is now on. Restart the PC, then click Install driver again.");
                    }
                    Ok(platform::DriverInstall::SecureBootOn) => self.error(
                        "Secure Boot is on, so Windows won't load a test-signed driver. Turn it off in your PC's firmware settings, or use Standard mode.",
                    ),
                    Err(e) => self.error(e),
                }
                self.refresh_devices();
                self.start_audio();
            }
            Message::DirectDone(r) => {
                self.direct_busy = false;
                match r {
                    Ok(()) => self.info("Done. Windows audio restarted with the change."),
                    Err(e) => self.error(e),
                }
                self.refresh_devices();
                self.start_audio();
            }
            Message::OpenSoundSettings => {
                if let Err(e) = platform::open_sound_settings() {
                    self.error(format!("Could not open sound settings: {e}"));
                }
            }
            Message::RestartAudio => self.start_audio(),
            Message::StartAtLogin(on) => match autostart::set_enabled(on) {
                Ok(()) => {
                    self.settings.start_at_login = on;
                    self.autostart_enabled = on;
                    self.dirty_since = Some(Instant::now());
                }
                Err(e) => self.error(format!("Could not change start at login: {e}")),
            },
            Message::PickFile(purpose) => return pick_file(purpose, self.export_name(purpose)),
            Message::FilePicked(purpose, Some(path)) => self.file_picked(purpose, path),
            Message::FilePicked(_, None) => {}
            Message::ImportConfirm => {
                if let Some(p) = self.import_preview.take() {
                    self.apply_import(p);
                }
            }
            Message::ImportCancel => self.import_preview = None,
            Message::ResetAll => {
                let keep_login = self.settings.start_at_login;
                self.settings = Settings {
                    start_at_login: keep_login,
                    ..Settings::default()
                };
                self.eq_selected = 0;
                self.changed();
                self.info("All settings reset to defaults.");
            }
            Message::Quit => return self.quit(),
            Message::UpdateCheck { manual } => return self.update_check(manual),
            Message::UpdateChecked { manual, result } => {
                self.update.last_check = Some(Instant::now());
                match result {
                    Ok(m) => {
                        let newer = m.is_newer();
                        self.update.newest = Some(m);
                        self.update.state = if newer {
                            UpdateState::Available
                        } else {
                            UpdateState::UpToDate
                        };
                    }
                    // A failed background check stays quiet (offline…);
                    // one you asked for says why.
                    Err(e) if manual => self.update.state = UpdateState::Failed(e),
                    Err(_) => {
                        if self.update.state == UpdateState::Checking {
                            self.update.state = UpdateState::Idle;
                        }
                    }
                }
            }
            Message::UpdateStart => return self.update_start(),
            Message::UpdateInstalled(result) => match result {
                Ok(cut) => {
                    if let Err(e) = update::install::launch(&cut) {
                        self.update.state = UpdateState::Failed(e);
                    } else if cut == update::install::Cutover::QuitNow {
                        return self.quit();
                    } else {
                        // The new copy asks this one to quit (see tick).
                        self.update.state = UpdateState::Restarting;
                        self.update.handover_by = Some(Instant::now() + Duration::from_secs(90));
                    }
                }
                Err(e) => self.update.state = UpdateState::Failed(e),
            },
            Message::UpdateAuto(on) => {
                self.settings.check_for_updates = on;
                self.dirty_since = Some(Instant::now());
            }
            Message::UpdateCopyCommand => {
                if let Some(c) = self.update.kind.manual_command() {
                    return iced::clipboard::write(c);
                }
            }
            Message::UpdateOpenPage => {
                if let Err(e) = platform::open_url(&update::release_page()) {
                    self.error(format!("Could not open the release page: {e}"));
                }
            }
        }
        Task::none()
    }

    fn redecide(&mut self) {
        if self.settings.auto.enabled
            && let Some(d) = automode::decide(
                &self.settings.auto,
                &self.known,
                Os::current(),
                &self.playing,
            )
        {
            self.set_preset(d.preset);
            self.decision = Some(d);
        }
    }

    fn quit(&mut self) -> Task<Message> {
        if self.dirty_since.is_some() {
            self.save_now();
        }
        self.running = None;
        iced::exit()
    }

    /// The info view's live figures (every tick while it is open).
    fn refresh_info(&mut self) {
        let Some(m) = self.running.as_ref().and_then(Running::mixer) else {
            return;
        };
        m.inspect(self.info.as_deref());
        let Some(id) = self.info.clone() else {
            return;
        };
        self.insight = m.insight();
        if self.ticks.is_multiple_of(10) || self.info_settings.is_none() {
            self.info_settings = m.settings_for(&id);
        }
        let rate = self.status.sample_rate.max(1) as f32;
        let before = spectrum::bands(&self.insight.before_dynamic, rate);
        let after = spectrum::bands(&self.insight.after_dynamic, rate);
        spectrum::smooth(&mut self.spectrum_before, &before);
        spectrum::smooth(&mut self.spectrum_after, &after);
    }

    fn update_check(&mut self, manual: bool) -> Task<Message> {
        if matches!(
            self.update.state,
            UpdateState::Checking
                | UpdateState::Downloading
                | UpdateState::Installing
                | UpdateState::Restarting
        ) {
            return Task::none();
        }
        if manual {
            self.update.state = UpdateState::Checking;
        }
        self.update.last_check = Some(Instant::now());
        let url = update::manifest_url();
        Task::perform(
            background(move || update::fetch_manifest(&url)),
            move |result| Message::UpdateChecked { manual, result },
        )
    }

    fn update_start(&mut self) -> Task<Message> {
        let Some(m) = self.update.newest.clone() else {
            return Task::none();
        };
        let kind = self.update.kind.clone();
        let Some(entry) = kind.pick(&m.files).cloned() else {
            self.update.state =
                UpdateState::Failed("this release has no file for this kind of install".into());
            return Task::none();
        };
        self.update.state = UpdateState::Downloading;
        self.update.total = entry.size;
        self.update.done = std::sync::Arc::default();
        let done = self.update.done.clone();
        let url = m.url_of(&update::manifest_url(), &entry.name);
        Task::perform(
            background(move || {
                let dir = update::staging_dir();
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("can't save the download: {e}"))?;
                let file = dir.join(&entry.name);
                update::download(&url, &entry, &file, &done)?;
                // Tell the UI we're past downloading (it shows "Installing"
                // once the count reaches the total).
                done.store(entry.size, std::sync::atomic::Ordering::Relaxed);
                update::install::install(&kind, &file)
            }),
            Message::UpdateInstalled,
        )
    }

    fn tick(&mut self) -> Task<Message> {
        self.ticks += 1;
        // Updates: a newer copy asked this one to quit (it has taken over).
        if single::take_quit_request() {
            return self.quit();
        }
        if self.update.state == UpdateState::Downloading
            && self.update.total > 0
            && self.update.done.load(std::sync::atomic::Ordering::Relaxed) >= self.update.total
        {
            self.update.state = UpdateState::Installing;
        }
        if let Some(by) = self.update.handover_by
            && Instant::now() > by
        {
            self.update.handover_by = None;
            self.update.state = UpdateState::Failed(
                "the new version didn't start, so this one keeps running. Try again, or install it from the release page.".into(),
            );
        }
        // Look for updates a little after start, then every six hours.
        if self.store.is_some() && self.settings.check_for_updates {
            let due = match self.update.last_check {
                None => self.ticks >= 40,
                Some(t) => t.elapsed() > Duration::from_secs(6 * 3600),
            };
            if due {
                let t = self.update_check(false);
                return Task::batch([t, self.tick_rest()]);
            }
        }
        self.tick_rest()
    }

    fn tick_rest(&mut self) -> Task<Message> {
        if self.info.is_some() && self.window.is_some() {
            self.refresh_info();
        }
        // Windows Direct mode: hand changed settings to the APO.
        if self.settings.windows_mode == presets::WindowsMode::Direct
            && cfg!(windows)
            && self.store.is_some()
        {
            let now = (self.settings.clone(), self.active_preset);
            if self.direct_written.as_ref() != Some(&now) {
                self.direct_revision += 1;
                if platform::write_direct_config(&now.0, now.1, self.direct_revision).is_ok() {
                    self.direct_written = Some(now);
                }
            }
        }
        // Windows / macOS: the tray needs the running event loop, so it is
        // created on the first tick. Without one, keep a window open.
        if Tray::deferred() && self.ticks == 1 && self.store.is_some() {
            self.tray = Tray::start(self.tray_queue.clone());
            if self.tray.is_none() && self.window.is_none() {
                return self.open_window();
            }
        }
        if let Some(m) = self.running.as_ref().and_then(Running::mixer)
            && self.window.is_some()
            && self
                .ticks
                .is_multiple_of(if self.info.is_some() { 6 } else { 3 })
        {
            self.mixer_rows = m.rows();
            // A dismissed notice comes back if its problem ends and recurs.
            let active: std::collections::HashSet<(String, AppIssue)> = app_issues(self)
                .into_iter()
                .map(|(r, i)| (r.id.clone(), i))
                .collect();
            self.dismissed_issues.retain(|k| active.contains(k));
        }
        // About once a second either way (the tick is slower in the tray).
        let second = match (&self.window, &self.info) {
            (Some(_), Some(_)) => 20,
            (Some(_), None) => 10,
            _ => 2,
        };
        if self.ticks.is_multiple_of(second) {
            self.refresh_screens();
        }
        if let Some(r) = &self.running {
            let snap = r.status();
            if !snap.nonstandard {
                self.nonstandard_dismissed = false;
            }
            self.status = snap;
        }
        if self
            .dirty_since
            .is_some_and(|t| t.elapsed() > Duration::from_millis(500))
        {
            self.save_now();
        }
        let mut tasks = Vec::new();
        // Another launch asked this copy to show its window.
        if single::take_show_request() {
            self.tray_queue.push(TrayEvent::Open);
        }
        for e in self.tray_queue.drain() {
            match e {
                TrayEvent::Open => tasks.push(self.open_window()),
                TrayEvent::Quit => return self.quit(),
            }
        }
        if self.ticks.is_multiple_of(second)
            && !self.polling_apps
            && let Some(poll) = self.running.as_ref().map(platform::app_poller)
        {
            self.polling_apps = true;
            tasks.push(Task::perform(async move { poll() }, Message::AppsPolled));
        }
        Task::batch(tasks)
    }

    fn edit_band(&mut self, i: usize, f: impl FnOnce(&mut Band)) {
        if let Some(b) = self.current_eq_mut().and_then(|s| s.eq.bands.get_mut(i)) {
            f(b);
            *b = b.clamped();
            self.changed();
        }
    }

    fn edit_dyn(&mut self, i: usize, f: impl FnOnce(&mut DynamicBand)) {
        if let Some(b) = self.dyn_mut().bands.get_mut(i) {
            f(b);
            *b = b.clamped();
            self.changed();
        }
    }

    fn export_name(&self, purpose: FilePurpose) -> String {
        let base = match purpose {
            FilePurpose::ExportEqSlot => self
                .settings
                .eq_slots
                .get(self.eq_selected)
                .map_or("eq".into(), |s| s.name.clone()),
            FilePurpose::ExportDynamic => format!("{} dynamic preset", self.dyn_tab.label()),
            FilePurpose::ExportSurround => format!("{} surround", self.surround_layout().name()),
            FilePurpose::ExportBundle => "Open Surround settings".into(),
            _ => String::new(),
        };
        let clean: String = base
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("{clean}.json")
    }

    fn file_picked(&mut self, purpose: FilePurpose, path: PathBuf) {
        let result: Result<String, String> = match purpose {
            FilePurpose::ImportPreset => match PresetFile::load(&path) {
                Ok(p) => {
                    self.import_preview = Some(p);
                    return;
                }
                Err(e) => Err(e.to_string()),
            },
            FilePurpose::ExportEqSlot => match self.settings.eq_slots.get(self.eq_selected) {
                Some(s) => PresetFile::new(&s.name, PresetData::EqSlot(s.eq.clone()))
                    .save(&path)
                    .map(|()| "EQ slot exported.".into())
                    .map_err(|e| e.to_string()),
                None => Err("No EQ slot selected.".into()),
            },
            FilePurpose::ExportDynamic => {
                let p = self.settings.dynamic_preset(self.dyn_tab);
                PresetFile::new(
                    format!("{} preset", p.kind.label()),
                    PresetData::DynamicPreset(p),
                )
                .save(&path)
                .map(|()| "Dynamic preset exported.".into())
                .map_err(|e| e.to_string())
            }
            FilePurpose::ExportSurround => {
                let l = self.surround_layout();
                PresetFile::new(
                    format!("{} sliders", l.name()),
                    PresetData::LayoutSliders {
                        layout: l.name().into(),
                        params: self.settings.layout_params(l),
                    },
                )
                .save(&path)
                .map(|()| "Surround sliders exported.".into())
                .map_err(|e| e.to_string())
            }
            FilePurpose::ExportBundle => PresetFile::new(
                "Open Surround settings",
                PresetData::Bundle(Box::new(self.settings.clone())),
            )
            .save(&path)
            .map(|()| "All settings exported.".into())
            .map_err(|e| e.to_string()),
            FilePurpose::HeadphoneEq => std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|t| eq::autoeq::parse(&t).map_err(|e| e.to_string()))
                .map(|eq| {
                    let name = path
                        .file_stem()
                        .map_or("Headphones".into(), |s| s.to_string_lossy().into_owned());
                    self.settings.headphone_correction = Some(NamedEq { name, eq });
                    self.changed();
                    "Headphone correction loaded.".into()
                }),
            FilePurpose::Sofa => {
                self.settings.hrtf = HrtfSetting::Sofa(path);
                self.changed();
                Ok("SOFA file selected.".into())
            }
        };
        match result {
            Ok(m) => self.info(m),
            Err(e) => self.error(e),
        }
    }

    /// Apply a confirmed import (public for tests).
    pub fn apply_import(&mut self, p: PresetFile) {
        match p.data {
            PresetData::EqSlot(eq) => {
                self.settings.eq_slots.push(NamedEq { name: p.name, eq });
                self.eq_selected = self.settings.eq_slots.len() - 1;
            }
            PresetData::DynamicPreset(d) => {
                let k = d.kind;
                if let Some(slot) = self
                    .settings
                    .dynamic_presets
                    .iter_mut()
                    .find(|x| x.kind == k)
                {
                    *slot = d;
                }
            }
            PresetData::LayoutSliders { layout, params } => {
                self.settings.layouts.insert(layout, params);
            }
            PresetData::GlobalSliders(g) => {
                // Keep the user's output setup; take only the sound sliders.
                let keep = self.settings.global;
                self.settings.global = GlobalParams {
                    output_mode: keep.output_mode,
                    speaker_level_db: keep.speaker_level_db,
                    speaker_delay_ms: keep.speaker_delay_ms,
                    ..g
                };
            }
            PresetData::AppOverrides(list) => {
                for o in list {
                    self.settings
                        .auto
                        .overrides
                        .retain(|x| !x.app.eq_ignore_ascii_case(&o.app));
                    self.settings.auto.overrides.push(o);
                }
            }
            PresetData::Bundle(s) => {
                let device = self.settings.output_device.clone();
                self.settings = Settings {
                    output_device: device,
                    ..*s
                };
            }
        }
        self.changed();
        self.info("Preset imported.");
    }
}

fn pick_file(purpose: FilePurpose, default_name: String) -> Task<Message> {
    Task::perform(
        async move {
            let d = rfd::AsyncFileDialog::new();
            let handle = match purpose {
                FilePurpose::ImportPreset => {
                    d.add_filter("Open Surround preset", &["json"])
                        .pick_file()
                        .await
                }
                FilePurpose::HeadphoneEq => {
                    d.add_filter("AutoEq / Equalizer APO", &["txt"])
                        .set_title("Choose a ParametricEQ.txt")
                        .pick_file()
                        .await
                }
                FilePurpose::Sofa => d.add_filter("SOFA HRTF", &["sofa"]).pick_file().await,
                _ => {
                    d.add_filter("Open Surround preset", &["json"])
                        .set_file_name(&default_name)
                        .save_file()
                        .await
                }
            };
            handle.map(|h| h.path().to_path_buf())
        },
        move |p| Message::FilePicked(purpose, p),
    )
}
