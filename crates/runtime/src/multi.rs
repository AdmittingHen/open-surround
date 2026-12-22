// SPDX-License-Identifier: AGPL-3.0-only
//! Per-app mixing: every app is captured separately and gets its own
//! engine (its profile, its screen placement), volume and pass-through.
//!
//! ```text
//!  capture thread per app ──ring──┐
//!  capture thread per app ──ring──┼─► audio thread: per-app engine × volume
//!                                 │   → sum → limiter → Backend::write (paces)
//!  MultiController ──commands─────┘   worker thread builds engines/filters
//! ```
//!
//! The audio thread never allocates or blocks: engines and filters are
//! built on the worker thread, and everything replaced is sent back there
//! to be dropped.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use dsp_core::DEVICE_CHANNELS;
use dsp_core::limiter::Limiter;
use layout_detect::{Channel, Layout};
use renderers::{EarFilters, Engine, GlobalParams, OutputMode, Placement};

use crate::backend::{Backend, BackendError};
use crate::status::Status;

/// Most apps mixed at once.
pub const MAX_APPS: usize = 32;
/// Identifies an app stream (the platform's stream/process id).
pub type AppKey = u32;
const NO_LAYOUT: u8 = u8::MAX;
const EMPTY: u32 = u32::MAX;

/// Per-app meters and detection, readable from any thread.
#[derive(Debug)]
pub struct AppStatus {
    keys: [AtomicU32; MAX_APPS],
    peak: [AtomicU32; MAX_APPS],
    layout: [AtomicU8; MAX_APPS],
    mono: [AtomicBool; MAX_APPS],
    nonstandard: [AtomicBool; MAX_APPS],
    stopped: [AtomicBool; MAX_APPS],
}

impl Default for AppStatus {
    fn default() -> Self {
        Self {
            keys: std::array::from_fn(|_| AtomicU32::new(EMPTY)),
            peak: std::array::from_fn(|_| AtomicU32::new(0)),
            layout: std::array::from_fn(|_| AtomicU8::new(NO_LAYOUT)),
            mono: std::array::from_fn(|_| AtomicBool::new(false)),
            nonstandard: std::array::from_fn(|_| AtomicBool::new(false)),
            stopped: std::array::from_fn(|_| AtomicBool::new(false)),
        }
    }
}

/// One app's live state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppMeter {
    pub key: AppKey,
    /// Output peak after volume (linear).
    pub peak: f32,
    pub layout: Option<Layout>,
    /// Mono or dual-mono content (also detected on pass-through apps).
    pub mono: bool,
    /// A channel pattern that isn't a standard layout (played as `layout`).
    pub nonstandard: bool,
    /// Stopped until its audio format changes.
    pub stopped: bool,
}

impl AppStatus {
    pub fn snapshot(&self) -> Vec<AppMeter> {
        (0..MAX_APPS)
            .filter_map(|i| {
                let key = self.keys[i].load(Ordering::Relaxed);
                (key != EMPTY).then(|| AppMeter {
                    key,
                    peak: f32::from_bits(self.peak[i].load(Ordering::Relaxed)),
                    layout: Layout::ALL
                        .get(usize::from(self.layout[i].load(Ordering::Relaxed)))
                        .copied(),
                    mono: self.mono[i].load(Ordering::Relaxed),
                    nonstandard: self.nonstandard[i].load(Ordering::Relaxed),
                    stopped: self.stopped[i].load(Ordering::Relaxed),
                })
            })
            .collect()
    }
}

/// How an app is mixed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mix {
    /// 0.0–1.0.
    pub volume: f32,
    pub passthrough: bool,
}

impl Default for Mix {
    fn default() -> Self {
        Self {
            volume: 1.0,
            passthrough: false,
        }
    }
}

/// Builds an engine for an app (runs on the worker thread).
pub type EngineBuilder = Box<dyn FnOnce() -> Engine + Send>;

// Commands go through a lock-free queue to the audio thread: unboxed, so
// it never has to free memory.
#[allow(clippy::large_enum_variant)]
enum Command {
    Add(Box<AppChannel>),
    Remove(AppKey),
    SetMix(AppKey, Mix),
    Engine(AppKey, Box<Engine>),
    Global(AppKey, GlobalParams),
    Placement(AppKey, Option<(Placement, [EarFilters; 2])>),
    Enabled(bool),
    StopUntilFormatChanges(AppKey),
}

/// Things the audio thread hands back for dropping (held only to be
/// dropped on the worker thread, never read).
#[allow(dead_code)]
enum Garbage {
    App(Box<AppChannel>),
    Engine(Box<Engine>),
    Filters(Option<[EarFilters; 2]>),
}

struct AppChannel {
    key: AppKey,
    input: rtrb::Consumer<f32>,
    engine: Box<Engine>,
    mix: Mix,
    /// Smoothed gain (avoids clicks on volume changes).
    gain: f32,
    block_in: Vec<f32>,
    block_out: Vec<f32>,
    slot: usize,
    /// Layout detection for apps not run through their engine
    /// (pass-through), so they still report what they play.
    detector: layout_detect::LayoutDetector,
    /// Channels last seen active (for "stop until the format changes").
    last_active: layout_detect::ChannelSet,
    /// Enough audio queued to play smoothly. Captures arrive in bursts;
    /// playing a block that is only partly there leaves a gap in every
    /// block (a harsh buzz), so an app waits until a few blocks are
    /// queued, and after running dry waits again.
    primed: bool,
    /// Blocks spent waiting with some audio queued (a short sound or the
    /// end of a stream is played once it has waited long enough).
    waited: usize,
    /// Smallest backlog (samples) seen in the current window, and blocks
    /// counted in it: audio that has stayed queued for a whole window is
    /// only delay, so it is dropped.
    min_left: usize,
    window: usize,
    /// Blocks in a row with no audio at all; a paused app stops costing
    /// processing once its sound has died away.
    idle: usize,
    /// Blocks queued before playing: starts at [`PRIME_BLOCKS`] and grows
    /// each time the app runs dry (a jumpy capture gets a little more
    /// cushion), shrinking again after a long calm stretch.
    target: usize,
    /// Blocks played since the app last ran dry.
    calm: usize,
    /// The last block of input actually played (to fade out from when the
    /// app runs dry, instead of cutting to silence).
    last_in: Vec<f32>,
    /// Audio to crossfade from at the start of the next block: what would
    /// have followed (when queued audio is skipped) or silence (after a
    /// gap). Avoids clicks at every seam.
    seam: Vec<f32>,
    seam_len: usize,
    /// The previous engine, faded out over a few blocks after a profile or
    /// setting change, so the switch doesn't click.
    old_engine: Option<Box<Engine>>,
    fade: usize,
    fade_out: Vec<f32>,
    /// A new engine warming up on the app's audio (unheard) before the
    /// crossfade, so it doesn't start from silence.
    pending: Option<Box<Engine>>,
    warm: usize,
    warm_out: Vec<f32>,
    /// Its input faded in at first: starting mid-sound would echo out of
    /// its delay lines as a click.
    warm_in: Vec<f32>,
}

/// Blocks per backlog check (~0.5 s at 128-frame blocks, 48 kHz).
const TRIM_WINDOW: usize = 192;

/// Blocks queued before an app starts (or restarts after running dry).
const PRIME_BLOCKS: usize = 2;
/// Most an app's cushion grows to after running dry (~16 ms at 128).
const MAX_PRIME_BLOCKS: usize = 6;
/// Frames crossfaded at a seam (skipped audio, a gap, a stream's end).
const SEAM: usize = 64;
/// Blocks an engine switch crossfades over.
const FADE_BLOCKS: usize = 4;
/// Blocks a new engine runs unheard first (~20 ms at 128).
const WARM_BLOCKS: usize = 8;

enum Job {
    Add {
        key: AppKey,
        input: rtrb::Consumer<f32>,
        build: EngineBuilder,
        mix: Mix,
    },
    Engine(AppKey, EngineBuilder),
    Placement(AppKey, Option<Placement>, EngineBuilder),
    Quit,
}

/// Control handle for a running multi-app host.
pub struct MultiController {
    jobs: mpsc::Sender<Job>,
    direct: mpsc::Sender<Command>,
    status: Arc<Status>,
    apps: Arc<AppStatus>,
    running: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for MultiController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiController").finish_non_exhaustive()
    }
}

/// Settings for [`MultiHost::spawn`].
#[derive(Debug, Clone)]
pub struct MultiConfig {
    pub sample_rate: u32,
    pub block: usize,
    pub output_mode: OutputMode,
    /// Real output channels (in [`Channel`] order).
    pub output_layout: Vec<Channel>,
    pub enabled: bool,
}

pub struct MultiHost;

impl MultiHost {
    /// Start mixing to `backend` (only its `write` side is used; per-app
    /// audio arrives through [`MultiController::add_app`]).
    pub fn spawn(backend: Box<dyn Backend>, cfg: MultiConfig) -> MultiController {
        let status = Arc::new(Status::default());
        let apps = Arc::new(AppStatus::default());
        let running = Arc::new(AtomicBool::new(true));
        // Commands to the audio thread: bounded ring, filled by the worker.
        let (cmd_tx, mut cmd_rx) = rtrb::RingBuffer::<Command>::new(256);
        let (mut garbage_tx, mut garbage_rx) = rtrb::RingBuffer::<Garbage>::new(256);
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (direct_tx, direct_rx) = mpsc::channel::<Command>();

        status.set_sample_rate(cfg.sample_rate);
        status.set_backend(backend.name());
        status.set_enabled(cfg.enabled);

        // Worker: builds engines/filters, forwards commands, drops garbage.
        let w_running = running.clone();
        let (wb, woc, wrate) = (cfg.block, cfg.output_layout.len().max(1), cfg.sample_rate);
        let worker = std::thread::Builder::new()
            .name("opensurround-mix-worker".into())
            .spawn(move || {
                let mut cmd_tx = cmd_tx;
                let send = |c: Command, tx: &mut rtrb::Producer<Command>| {
                    let mut c = c;
                    loop {
                        match tx.push(c) {
                            Ok(()) => break,
                            Err(rtrb::PushError::Full(back)) => {
                                c = back;
                                std::thread::sleep(Duration::from_millis(1));
                            }
                        }
                    }
                };
                while w_running.load(Ordering::Relaxed) {
                    while let Ok(g) = garbage_rx.pop() {
                        drop(g);
                    }
                    while let Ok(c) = direct_rx.try_recv() {
                        send(c, &mut cmd_tx);
                    }
                    match job_rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(Job::Add {
                            key,
                            input,
                            build,
                            mix,
                        }) => {
                            let engine = Box::new(build());
                            let ch = engine.output_channels().max(woc);
                            let app = Box::new(AppChannel {
                                key,
                                input,
                                engine,
                                mix,
                                gain: mix.volume,
                                block_in: vec![0.0; wb * DEVICE_CHANNELS],
                                block_out: vec![0.0; wb * ch],
                                slot: 0,
                                detector: layout_detect::LayoutDetector::new(
                                    layout_detect::DetectorConfig::default(),
                                    wrate as f32,
                                ),
                                last_active: layout_detect::ChannelSet::default(),
                                primed: false,
                                waited: 0,
                                min_left: usize::MAX,
                                window: 0,
                                idle: 0,
                                target: PRIME_BLOCKS,
                                calm: 0,
                                last_in: vec![0.0; wb * DEVICE_CHANNELS],
                                seam: vec![0.0; SEAM * DEVICE_CHANNELS],
                                // Fade in (it may start mid-sound, e.g.
                                // an app already playing).
                                seam_len: SEAM.min(wb),
                                old_engine: None,
                                fade: 0,
                                fade_out: vec![0.0; wb * ch],
                                pending: None,
                                warm: 0,
                                warm_out: vec![0.0; wb * ch],
                                warm_in: vec![0.0; wb * DEVICE_CHANNELS],
                            });
                            send(Command::Add(app), &mut cmd_tx);
                        }
                        Ok(Job::Engine(key, build)) => {
                            send(Command::Engine(key, Box::new(build())), &mut cmd_tx);
                        }
                        Ok(Job::Placement(key, p, build)) => {
                            // Filters come from a throwaway engine with the
                            // app's HRTF/block size.
                            let filters = p.map(|p| (p, build().filter_builder().build_placed(p)));
                            send(Command::Placement(key, filters), &mut cmd_tx);
                        }
                        Ok(Job::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                while let Ok(g) = garbage_rx.pop() {
                    drop(g);
                }
            })
            .expect("spawn mix worker");

        let a_status = status.clone();
        let a_apps = apps.clone();
        let a_running = running.clone();
        let audio = std::thread::Builder::new()
            .name("opensurround-mix".into())
            .spawn(move || {
                audio_thread(
                    backend,
                    cfg,
                    &mut cmd_rx,
                    &mut garbage_tx,
                    &a_status,
                    &a_apps,
                    &a_running,
                );
            })
            .expect("spawn mix audio thread");

        MultiController {
            jobs: job_tx,
            direct: direct_tx,
            status,
            apps,
            running,
            threads: vec![audio, worker],
        }
    }
}

impl MultiController {
    pub fn status(&self) -> &Arc<Status> {
        &self.status
    }

    pub fn apps(&self) -> &Arc<AppStatus> {
        &self.apps
    }

    /// Start mixing an app: `input` carries its interleaved 12-channel
    /// audio; `build` makes its engine (on the worker thread).
    pub fn add_app(&self, key: AppKey, input: rtrb::Consumer<f32>, build: EngineBuilder, mix: Mix) {
        let _ = self.jobs.send(Job::Add {
            key,
            input,
            build,
            mix,
        });
    }

    pub fn remove_app(&self, key: AppKey) {
        let _ = self.direct.send(Command::Remove(key));
    }

    pub fn set_mix(&self, key: AppKey, mix: Mix) {
        let _ = self.direct.send(Command::SetMix(key, mix));
    }

    /// Replace an app's engine (new profile).
    pub fn set_engine(&self, key: AppKey, build: EngineBuilder) {
        let _ = self.jobs.send(Job::Engine(key, build));
    }

    /// Change an app's surround settings without a new engine (real-time
    /// safe; the output channel count must stay the same).
    pub fn set_global(&self, key: AppKey, global: GlobalParams) {
        let _ = self.direct.send(Command::Global(key, global));
    }

    /// Place an app at a screen (`None` = full surround). `build` makes an
    /// engine matching the app's (used only to build the filters).
    pub fn set_placement(&self, key: AppKey, placement: Option<Placement>, build: EngineBuilder) {
        let _ = self.jobs.send(Job::Placement(key, placement, build));
    }

    pub fn set_enabled(&self, on: bool) {
        let _ = self.direct.send(Command::Enabled(on));
    }

    /// Silence an app until it plays a different channel layout.
    pub fn stop_until_format_changes(&self, key: AppKey) {
        let _ = self.direct.send(Command::StopUntilFormatChanges(key));
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        let _ = self.jobs.send(Job::Quit);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for MultiController {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Unprocessed: the app's channels to the real output (stereo outputs get
/// a downmix; speaker outputs get matching channels).
fn pass_through(input: &[f32], out: &mut [f32], layout: &[Channel], mode: OutputMode) {
    let n = layout.len();
    let frames = out.len() / n;
    const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
    for f in 0..frames {
        let i = &input[f * DEVICE_CHANNELS..(f + 1) * DEVICE_CHANNELS];
        let o = &mut out[f * n..(f + 1) * n];
        if mode == OutputMode::SurroundSpeakers {
            for (k, ch) in layout.iter().enumerate() {
                o[k] = i[*ch as usize];
            }
        } else {
            let c = K * (i[Channel::FrontCenter as usize] + i[Channel::Lfe as usize]);
            let l = i[0] + c + K * (i[Channel::SideLeft as usize] + i[Channel::BackLeft as usize]);
            let r =
                i[1] + c + K * (i[Channel::SideRight as usize] + i[Channel::BackRight as usize]);
            o[0] = l;
            if n > 1 {
                o[1] = r;
            }
        }
    }
}

/// Drop `count` queued samples of an app (only delay), keeping the start of
/// what was dropped to crossfade from, so the jump doesn't click.
fn skip(a: &mut AppChannel, count: usize) {
    if let Ok(chunk) = a.input.read_chunk(count) {
        let (x, y) = chunk.as_slices();
        let keep = (SEAM * DEVICE_CHANNELS).min(count);
        let from_x = keep.min(x.len());
        a.seam[..from_x].copy_from_slice(&x[..from_x]);
        a.seam[from_x..keep].copy_from_slice(&y[..keep - from_x]);
        a.seam[keep..].fill(0.0);
        a.seam_len = keep / DEVICE_CHANNELS;
        chunk.commit_all();
    }
}

#[allow(clippy::too_many_arguments)]
fn audio_thread(
    mut backend: Box<dyn Backend>,
    cfg: MultiConfig,
    cmds: &mut rtrb::Consumer<Command>,
    garbage: &mut rtrb::Producer<Garbage>,
    status: &Status,
    app_status: &AppStatus,
    running: &AtomicBool,
) {
    let b = cfg.block;
    let oc = cfg.output_layout.len().max(1);
    let mut apps: Vec<Box<AppChannel>> = Vec::with_capacity(MAX_APPS);
    let mut free_slots: Vec<usize> = (0..MAX_APPS).rev().collect();
    let mut mix = vec![0.0f32; b * oc];
    // Every app's input summed (for the home screen's input meters).
    let mut insum = vec![0.0f32; b * DEVICE_CHANNELS];
    let mut master = status.master_volume();
    let mut limiter = Limiter::new(oc, cfg.sample_rate as f32, -1.0, 1.0, 80.0);
    let mut enabled = cfg.enabled;
    // Per-frame gain smoothing: ~20 ms to settle.
    let smooth = (-1.0 / (0.02 * cfg.sample_rate as f32)).exp();
    status.set_running(true);

    let retire = |g: Garbage, garbage: &mut rtrb::Producer<Garbage>| {
        // If the garbage ring is ever full, keeping the item alive is
        // better than freeing on the audio thread.
        if let Err(rtrb::PushError::Full(g)) = garbage.push(g) {
            std::mem::forget(g);
        }
    };

    while running.load(Ordering::Relaxed) {
        while let Ok(c) = cmds.pop() {
            match c {
                Command::Add(mut app) => {
                    if let Some(i) = apps.iter().position(|a| a.key == app.key) {
                        let old = apps.swap_remove(i);
                        app_status.keys[old.slot].store(EMPTY, Ordering::Relaxed);
                        free_slots.push(old.slot);
                        retire(Garbage::App(old), garbage);
                    }
                    match free_slots.pop() {
                        Some(slot) if apps.len() < MAX_APPS => {
                            app.slot = slot;
                            app_status.keys[slot].store(app.key, Ordering::Relaxed);
                            app_status.peak[slot].store(0, Ordering::Relaxed);
                            app_status.layout[slot].store(NO_LAYOUT, Ordering::Relaxed);
                            app_status.mono[slot].store(false, Ordering::Relaxed);
                            app_status.nonstandard[slot].store(false, Ordering::Relaxed);
                            app_status.stopped[slot].store(false, Ordering::Relaxed);
                            apps.push(app);
                        }
                        // Too many apps: this one isn't mixed.
                        _ => retire(Garbage::App(app), garbage),
                    }
                }
                Command::Remove(key) => {
                    if let Some(i) = apps.iter().position(|a| a.key == key) {
                        let old = apps.swap_remove(i);
                        app_status.keys[old.slot].store(EMPTY, Ordering::Relaxed);
                        free_slots.push(old.slot);
                        retire(Garbage::App(old), garbage);
                    }
                }
                Command::SetMix(key, m) => {
                    if let Some(a) = apps.iter_mut().find(|a| a.key == key) {
                        a.mix = m;
                    }
                }
                Command::Engine(key, mut e) => {
                    if let Some(a) = apps.iter_mut().find(|a| a.key == key) {
                        // Keep the app's placement across profile changes.
                        if let Some(p) = a.engine.placement() {
                            let f = e.filter_builder().build_placed(p);
                            retire(Garbage::Filters(e.install_placement(Some((p, f)))), garbage);
                        }
                        // Same output: warm it up, then crossfade to it.
                        if e.output_channels() == a.engine.output_channels()
                            && a.warm_out.len() >= b * e.output_channels()
                        {
                            if let Some(older) = a.pending.replace(e) {
                                retire(Garbage::Engine(older), garbage);
                            }
                            a.warm = 0;
                            continue;
                        }
                        std::mem::swap(&mut a.engine, &mut e);
                    }
                    retire(Garbage::Engine(e), garbage);
                }
                Command::Global(key, g) => {
                    if let Some(a) = apps.iter_mut().find(|a| a.key == key)
                        && a.engine.channels_for(&g) == a.engine.output_channels()
                    {
                        a.engine.set_global(g);
                        if let Some(p) = &mut a.pending {
                            p.set_global(g);
                        }
                    }
                }
                Command::Placement(key, p) => {
                    if let Some(a) = apps.iter_mut().find(|a| a.key == key) {
                        // (A new engine still warming up takes over now, so
                        // the placement lands on the one that stays.)
                        if let Some(mut new) = a.pending.take() {
                            std::mem::swap(&mut a.engine, &mut new);
                            retire(Garbage::Engine(new), garbage);
                        }
                        retire(Garbage::Filters(a.engine.install_placement(p)), garbage);
                    } else {
                        retire(Garbage::Filters(p.map(|(_, f)| f)), garbage);
                    }
                }
                Command::Enabled(on) => {
                    enabled = on;
                    status.set_enabled(on);
                }
                Command::StopUntilFormatChanges(key) => {
                    if let Some(a) = apps.iter_mut().find(|a| a.key == key) {
                        a.engine.stop_until_format_changes(a.last_active);
                    }
                }
            }
        }

        mix.fill(0.0);
        insum.fill(0.0);
        let mut active = layout_detect::ChannelSet::default();
        let mut loudest: (f32, Option<usize>) = (0.0, None);
        let idle_blocks = 3 * cfg.sample_rate as usize / b.max(1);
        let calm_blocks = 30 * cfg.sample_rate as usize / b.max(1);
        for (i, a) in apps.iter_mut().enumerate() {
            // Take one block of this app's audio (silence if it's behind).
            let need = b * DEVICE_CHANNELS;
            // Bound the backlog: never more than ~8 blocks above the cushion.
            let excess = a.input.slots().saturating_sub((8 + a.target) * need) / DEVICE_CHANNELS
                * DEVICE_CHANNELS;
            if excess > 0 {
                skip(a, excess);
                status.add_adjustment();
            }
            let avail = a.input.slots() / DEVICE_CHANNELS * DEVICE_CHANNELS;
            // Whole blocks only, never a partly filled one, except the last
            // bit of a sound once nothing more has come for a while.
            let mut concealed = false;
            let n = if avail >= need
                && (a.primed || avail >= a.target * need || a.waited >= a.target)
            {
                a.primed = true;
                a.waited = 0;
                need
            } else if avail > 0 && a.waited >= a.target {
                a.primed = false;
                a.waited = 0;
                avail
            } else {
                if a.primed {
                    // Ran dry: fade out from what just played (backwards,
                    // so it joins without a jump), give it more cushion.
                    a.primed = false;
                    status.add_xrun();
                    a.target = (a.target + 1).min(MAX_PRIME_BLOCKS);
                    a.calm = 0;
                    for f in 0..b {
                        let w = 1.0 - (f + 1) as f32 / b as f32;
                        let src = (b - 1 - f) * DEVICE_CHANNELS;
                        for c in 0..DEVICE_CHANNELS {
                            a.block_in[f * DEVICE_CHANNELS + c] = a.last_in[src + c] * w;
                        }
                    }
                    a.seam[..].fill(0.0);
                    a.seam_len = SEAM.min(b);
                    concealed = true;
                }
                if avail > 0 {
                    a.waited += 1;
                }
                0
            };
            if n > 0
                && let Ok(chunk) = a.input.read_chunk(n)
            {
                let (x, y) = chunk.as_slices();
                a.block_in[..x.len()].copy_from_slice(x);
                a.block_in[x.len()..x.len() + y.len()].copy_from_slice(y);
                chunk.commit_all();
            }
            if n > 0 {
                let frames = n / DEVICE_CHANNELS;
                // Crossfade from what was cut off (or from silence).
                let len = a.seam_len.min(frames);
                for f in 0..len {
                    let w = (f + 1) as f32 / (len + 1) as f32;
                    for c in 0..DEVICE_CHANNELS {
                        let k = f * DEVICE_CHANNELS + c;
                        a.block_in[k] = a.block_in[k] * w + a.seam[k] * (1.0 - w);
                    }
                }
                a.seam_len = 0;
                if n < need {
                    // The end of a sound: fade its last moment out.
                    let len = SEAM.min(frames);
                    for f in 0..len {
                        let w = f as f32 / len as f32;
                        for c in 0..DEVICE_CHANNELS {
                            a.block_in[(frames - 1 - f) * DEVICE_CHANNELS + c] *= w;
                        }
                    }
                    a.seam[..].fill(0.0);
                    a.seam_len = SEAM.min(b);
                }
            }
            if n > 0 || !concealed {
                a.block_in[n..].fill(0.0);
            }
            if n > 0 {
                a.last_in.copy_from_slice(&a.block_in);
            }
            // Standing backlog: if more than the cushion stayed queued for
            // the whole window (e.g. what piled up while the app's engine
            // was built), it only adds delay; drop it.
            if a.primed {
                a.calm += 1;
                if a.calm > calm_blocks && a.target > PRIME_BLOCKS {
                    a.target -= 1;
                    a.calm = 0;
                }
                a.min_left = a.min_left.min(a.input.slots());
                a.window += 1;
                if a.window >= TRIM_WINDOW {
                    // Only a real pile-up (over a block above the cushion
                    // at the lowest point): small jitter is left alone.
                    let extra = if a.min_left > (a.target + 1) * need {
                        (a.min_left - a.target * need) / DEVICE_CHANNELS * DEVICE_CHANNELS
                    } else {
                        0
                    };
                    if extra > 0 {
                        skip(a, extra);
                        status.add_adjustment();
                    }
                    a.min_left = usize::MAX;
                    a.window = 0;
                }
            } else {
                a.min_left = usize::MAX;
                a.window = 0;
            }
            if n == 0 && avail == 0 && !concealed {
                a.idle = a.idle.saturating_add(1);
            } else {
                a.idle = 0;
            }
            // Nothing for ~3 s: its reverb and EQ tails have died away, so
            // skip it until audio comes back.
            if a.idle > idle_blocks {
                let old = f32::from_bits(app_status.peak[a.slot].load(Ordering::Relaxed));
                app_status.peak[a.slot].store((old * 0.85).to_bits(), Ordering::Relaxed);
                if let Some(e) = a.old_engine.take() {
                    retire(Garbage::Engine(e), garbage);
                }
                if let Some(mut new) = a.pending.take() {
                    std::mem::swap(&mut a.engine, &mut new);
                    retire(Garbage::Engine(new), garbage);
                }
                continue;
            }
            for (s, v) in insum.iter_mut().zip(&a.block_in) {
                *s += *v;
            }

            let out = &mut a.block_out[..b * oc];
            let det = if !enabled || a.mix.passthrough || a.engine.output_channels() != oc {
                // Pass-through (or an engine for another output mode, being
                // replaced): still detect what the app plays.
                pass_through(&a.block_in, out, &cfg.output_layout, cfg.output_mode);
                app_status.stopped[a.slot].store(false, Ordering::Relaxed);
                if let Some(e) = a.old_engine.take() {
                    retire(Garbage::Engine(e), garbage);
                }
                // Not heard now: a waiting new engine takes over at once.
                if let Some(mut new) = a.pending.take() {
                    std::mem::swap(&mut a.engine, &mut new);
                    retire(Garbage::Engine(new), garbage);
                }
                a.detector.process_block(&a.block_in)
            } else {
                // A warmed-up new engine takes over from here.
                if a.warm >= WARM_BLOCKS
                    && let Some(mut new) = a.pending.take()
                {
                    std::mem::swap(&mut a.engine, &mut new);
                    if let Some(older) = a.old_engine.replace(new) {
                        retire(Garbage::Engine(older), garbage);
                    }
                    a.fade = FADE_BLOCKS;
                }
                let det = a.engine.process(&a.block_in, out);
                if let Some(p) = &mut a.pending {
                    if a.warm == 0 {
                        for (f, (o, i)) in a
                            .warm_in
                            .chunks_mut(DEVICE_CHANNELS)
                            .zip(a.block_in.chunks(DEVICE_CHANNELS))
                            .enumerate()
                        {
                            let w = (f + 1) as f32 / b as f32;
                            o.iter_mut().zip(i).for_each(|(o, i)| *o = i * w);
                        }
                        p.process(&a.warm_in, &mut a.warm_out[..b * oc]);
                    } else {
                        p.process(&a.block_in, &mut a.warm_out[..b * oc]);
                    }
                    a.warm += 1;
                }
                // Settings changed: crossfade from the old engine.
                if let Some(old) = &mut a.old_engine {
                    let fo = &mut a.fade_out[..b * oc];
                    old.process(&a.block_in, fo);
                    let total = (FADE_BLOCKS * b) as f32;
                    let done = (FADE_BLOCKS - a.fade) * b;
                    for f in 0..b {
                        let w = (done + f + 1) as f32 / total;
                        for c in 0..oc {
                            let k = f * oc + c;
                            out[k] = out[k] * w + fo[k] * (1.0 - w);
                        }
                    }
                    a.fade = a.fade.saturating_sub(1);
                    if a.fade == 0
                        && let Some(e) = a.old_engine.take()
                    {
                        retire(Garbage::Engine(e), garbage);
                    }
                }
                app_status.stopped[a.slot].store(a.engine.is_stopped(), Ordering::Relaxed);
                det
            };
            if !det.active.is_empty() {
                a.last_active = det.active;
            }
            active = layout_detect::ChannelSet(active.0 | det.active.0);
            let code = det.layout.map_or(NO_LAYOUT, |l| {
                Layout::ALL.iter().position(|x| *x == l).unwrap_or(0) as u8
            });
            app_status.layout[a.slot].store(code, Ordering::Relaxed);
            app_status.mono[a.slot].store(det.mono, Ordering::Relaxed);
            app_status.nonstandard[a.slot].store(det.nonstandard, Ordering::Relaxed);

            let target = a.mix.volume.clamp(0.0, 1.0);
            let mut peak = 0.0f32;
            for (k, v) in out.iter().enumerate() {
                if k % oc == 0 {
                    a.gain = target + (a.gain - target) * smooth;
                }
                let s = *v * a.gain;
                mix[k] += s;
                peak = peak.max(s.abs());
            }
            let old = f32::from_bits(app_status.peak[a.slot].load(Ordering::Relaxed));
            app_status.peak[a.slot].store((peak.max(old * 0.85)).to_bits(), Ordering::Relaxed);
            if peak > loudest.0 {
                loudest = (peak, Some(i));
            }
        }
        // Home screen: the loudest app's detection stands for "the layout";
        // the channel lights show every app's channels.
        if let Some(a) = loudest.1.and_then(|i| apps.get(i)) {
            let code = app_status.layout[a.slot].load(Ordering::Relaxed);
            let layout = Layout::ALL.get(usize::from(code)).copied();
            status.set_detection(
                layout,
                app_status.mono[a.slot].load(Ordering::Relaxed),
                app_status.nonstandard[a.slot].load(Ordering::Relaxed),
                active,
            );
            status.set_stopped(a.engine.is_stopped());
            status.set_dynamic(a.engine.dynamic_band_gains_db());
        } else if apps.is_empty() || active.is_empty() {
            status.set_detection(None, false, false, active);
        }

        // The system volume of the Open Surround device (volume keys).
        let master_target = status.master_volume();
        for f in 0..b {
            master = master_target + (master - master_target) * smooth;
            for v in &mut mix[f * oc..(f + 1) * oc] {
                *v *= master;
            }
        }
        limiter.process_interleaved(&mut mix);
        status.set_limiter_db(limiter.gain_reduction_db());
        status.set_meters(&insum, &mix, oc);
        match backend.write(&mix) {
            Ok(()) => status.add_block(),
            Err(BackendError::Fatal(e)) => {
                status.set_error(Some(e));
                break;
            }
            Err(BackendError::Disconnected(e)) => {
                status.add_xrun();
                status.set_error(Some(e));
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if let Some(us) = backend.device_latency_us() {
            let engine_frames = apps.first().map_or(0, |a| a.engine.latency_frames());
            let us = us + (engine_frames as f64 / f64::from(cfg.sample_rate) * 1e6) as u64;
            status.set_latency_us(us);
        }
    }
    status.set_running(false);
    for a in apps.drain(..) {
        retire(Garbage::App(a), garbage);
    }
}

#[cfg(test)]
mod tests;
