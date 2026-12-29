// SPDX-License-Identifier: AGPL-3.0-only
//! The audio thread and its controller.

// Boxed Vecs are deliberate: commands stay small, and the box carries the
// replaced data back to the worker thread so the audio thread never frees.
#![allow(clippy::box_collection)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dsp_core::DEVICE_CHANNELS;
use hrtf::HrtfSource;
use layout_detect::{Channel, Layout};
use renderers::{Engine, EqSettings, FilterBuilder, GlobalParams, LayoutFilters, LayoutParams};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::backend::{Backend, BackendError};
use crate::status::Status;

const COMMAND_CAPACITY: usize = 64;

enum Command {
    Global(GlobalParams),
    Eq(Box<EqSettings>),
    Layout {
        layout: Layout,
        params: LayoutParams,
        filters: Box<LayoutFilters>,
    },
    Hrtf {
        hrtf: Arc<dyn HrtfSource>,
        filters: Box<Vec<LayoutFilters>>,
    },
    StopUntilFormatChanges,
    Enabled(bool),
    Reset,
}

/// Things replaced on the audio thread, dropped on the worker thread.
enum Garbage {
    Eq(#[allow(dead_code)] Box<EqSettings>),
    Filters(#[allow(dead_code)] Box<LayoutFilters>),
    Hrtf(
        #[allow(dead_code)] Arc<dyn HrtfSource>,
        #[allow(dead_code)] Box<Vec<LayoutFilters>>,
    ),
}

enum Job {
    Layout(Layout, Box<LayoutParams>),
    Hrtf(Arc<dyn HrtfSource>),
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HostConfig {
    /// Start with processing on (off = pass audio through).
    pub enabled: bool,
    /// Target playback queue depth in blocks (drift control).
    pub target_queue_blocks: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            target_queue_blocks: 3,
        }
    }
}

/// Error from a [`Controller`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    /// The change alters the output channel count: rebuild the host with a
    /// new backend stream.
    NeedsRestart,
    /// The command queue is full (the audio thread is stalled).
    Busy,
    /// The audio thread has stopped.
    Stopped,
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ControlError::NeedsRestart => write!(f, "output changed: restarting audio"),
            ControlError::Busy => write!(f, "audio thread busy"),
            ControlError::Stopped => write!(f, "audio stopped"),
        }
    }
}

impl std::error::Error for ControlError {}

/// Starts hosts.
pub struct Host;

impl Host {
    /// Start processing `backend` through `engine` on a new audio thread.
    ///
    /// # Panics
    /// If the backend's channel count or sample rate does not match the engine.
    pub fn spawn(backend: Box<dyn Backend>, mut engine: Engine, cfg: HostConfig) -> Controller {
        assert_eq!(
            backend.output_channels(),
            engine.output_channels(),
            "backend and engine must agree on output channels"
        );
        assert!(
            (backend.sample_rate() as f32 - engine.sample_rate()).abs() < 0.5,
            "backend and engine must agree on sample rate"
        );
        let status = Arc::new(Status::default());
        status.set_backend(backend.name());
        status.set_sample_rate(backend.sample_rate());
        status.set_enabled(cfg.enabled);
        let (cmd_tx, cmd_rx) = RingBuffer::<Command>::new(COMMAND_CAPACITY);
        let (garbage_tx, garbage_rx) = RingBuffer::<Garbage>::new(COMMAND_CAPACITY);
        let stop = Arc::new(AtomicBool::new(false));
        let builder = engine.filter_builder();
        let layout_params = engine.all_layout_params();
        let global = *engine.global();
        let channels = engine.output_channels();
        let eq = engine.eq_settings().clone();
        engine.set_eq(eq);

        let audio = {
            let status = status.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("opensurround-audio".into())
                .spawn(move || audio_thread(backend, engine, cfg, cmd_rx, garbage_tx, status, stop))
                .expect("spawn audio thread")
        };

        let producer = Arc::new(Mutex::new(cmd_tx));
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let worker = {
            let producer = producer.clone();
            std::thread::Builder::new()
                .name("opensurround-worker".into())
                .spawn(move || worker_thread(builder, layout_params, job_rx, producer, garbage_rx))
                .expect("spawn worker thread")
        };

        Controller {
            producer,
            jobs: job_tx,
            status,
            stop,
            audio: Some(audio),
            worker: Some(worker),
            global,
            channels,
            layout_params,
        }
    }
}

/// Handle used by the GUI / control code. Dropping it stops audio.
pub struct Controller {
    producer: Arc<Mutex<Producer<Command>>>,
    jobs: mpsc::Sender<Job>,
    status: Arc<Status>,
    stop: Arc<AtomicBool>,
    audio: Option<JoinHandle<Box<dyn Backend>>>,
    worker: Option<JoinHandle<()>>,
    global: GlobalParams,
    channels: usize,
    layout_params: [LayoutParams; 12],
}

impl Controller {
    fn send(&self, cmd: Command) -> Result<(), ControlError> {
        if self.stop.load(Ordering::Relaxed)
            || self.audio.as_ref().is_some_and(JoinHandle::is_finished)
        {
            return Err(ControlError::Stopped);
        }
        self.producer
            .lock()
            .expect("producer lock")
            .push(cmd)
            .map_err(|_| ControlError::Busy)
    }

    pub fn status(&self) -> &Arc<Status> {
        &self.status
    }

    pub fn global(&self) -> &GlobalParams {
        &self.global
    }

    pub fn layout_params(&self, layout: Layout) -> LayoutParams {
        self.layout_params[renderers::engine::layout_index(layout)]
    }

    /// Change global sliders. Returns [`ControlError::NeedsRestart`] (and
    /// changes nothing) when the output channel count would change.
    pub fn set_global(&mut self, global: GlobalParams) -> Result<(), ControlError> {
        let global = global.clamped();
        let new_channels = match global.output_mode {
            renderers::OutputMode::SurroundSpeakers
                if self.global.output_mode == renderers::OutputMode::SurroundSpeakers =>
            {
                self.channels
            }
            renderers::OutputMode::SurroundSpeakers => usize::MAX,
            _ => 2,
        };
        if new_channels != self.channels {
            return Err(ControlError::NeedsRestart);
        }
        self.send(Command::Global(global))?;
        self.global = global;
        Ok(())
    }

    pub fn set_eq(&self, eq: EqSettings) -> Result<(), ControlError> {
        self.send(Command::Eq(Box::new(eq)))
    }

    /// Change one layout's sliders; filters are rebuilt on the worker thread
    /// (rapid slider drags are coalesced).
    pub fn set_layout(&mut self, layout: Layout, params: LayoutParams) -> Result<(), ControlError> {
        self.layout_params[renderers::engine::layout_index(layout)] = params.clamped();
        self.jobs
            .send(Job::Layout(layout, Box::new(params.clamped())))
            .map_err(|_| ControlError::Stopped)
    }

    /// Switch HRTF (its sample rate must match the stream).
    pub fn set_hrtf(&self, hrtf: Arc<dyn HrtfSource>) -> Result<(), ControlError> {
        self.jobs
            .send(Job::Hrtf(hrtf))
            .map_err(|_| ControlError::Stopped)
    }

    pub fn stop_until_format_changes(&self) -> Result<(), ControlError> {
        self.send(Command::StopUntilFormatChanges)
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), ControlError> {
        self.send(Command::Enabled(enabled))
    }

    pub fn reset(&self) -> Result<(), ControlError> {
        self.send(Command::Reset)
    }

    /// Stop audio and return the backend (for reuse or inspection).
    pub fn shutdown(mut self) -> Option<Box<dyn Backend>> {
        self.stop_threads()
    }

    fn stop_threads(&mut self) -> Option<Box<dyn Backend>> {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.jobs.send(Job::Quit);
        let backend = self.audio.take().and_then(|h| h.join().ok());
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        backend
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.stop_threads();
    }
}

fn worker_thread(
    mut builder: FilterBuilder,
    mut params: [LayoutParams; 12],
    jobs: mpsc::Receiver<Job>,
    producer: Arc<Mutex<Producer<Command>>>,
    mut garbage: Consumer<Garbage>,
) {
    let push = |cmd: Command| {
        let mut cmd = cmd;
        for _ in 0..200 {
            match producer.lock().expect("producer lock").push(cmd) {
                Ok(()) => return,
                Err(rtrb::PushError::Full(c)) => cmd = c,
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    loop {
        while garbage.pop().is_ok() {}
        let job = match jobs.recv_timeout(Duration::from_millis(50)) {
            Ok(j) => j,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        // Coalesce: keep only the newest request per layout / HRTF.
        let mut layouts: Vec<Layout> = Vec::new();
        let mut hrtf = None;
        let mut quit = false;
        for j in std::iter::once(job).chain(jobs.try_iter()) {
            match j {
                Job::Layout(l, p) => {
                    params[renderers::engine::layout_index(l)] = *p;
                    if !layouts.contains(&l) {
                        layouts.push(l);
                    }
                }
                Job::Hrtf(h) => hrtf = Some(h),
                Job::Quit => quit = true,
            }
        }
        if quit {
            break;
        }
        if let Some(h) = hrtf
            && let Some(next) = builder.with_hrtf(h)
        {
            builder = next;
            push(Command::Hrtf {
                hrtf: builder.hrtf().clone(),
                filters: Box::new(builder.build_all(&params)),
            });
            // The full rebuild already covers pending layout changes.
            for l in layouts.drain(..) {
                push(Command::Layout {
                    layout: l,
                    params: params[renderers::engine::layout_index(l)],
                    filters: Box::new(
                        builder.build(l, &params[renderers::engine::layout_index(l)]),
                    ),
                });
            }
        }
        for l in layouts {
            let p = params[renderers::engine::layout_index(l)];
            push(Command::Layout {
                layout: l,
                params: p,
                filters: Box::new(builder.build(l, &p)),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// Speed change per second of queue above (or below) its target.
const DRIFT_PER_SEC: f64 = 0.2;
/// Largest speed change used to follow the output clock.
const MAX_DRIFT: f64 = 0.005;

#[allow(clippy::too_many_lines)]
fn audio_thread(
    mut backend: Box<dyn Backend>,
    mut engine: Engine,
    cfg: HostConfig,
    mut commands: Consumer<Command>,
    mut garbage: Producer<Garbage>,
    status: Arc<Status>,
    stop: Arc<AtomicBool>,
) -> Box<dyn Backend> {
    // Fading tails must not drop into slow subnormal floats once sound stops.
    fpmode::flush_denormals_on_this_thread();
    let b = engine.block_frames();
    let oc = engine.output_channels();
    let sr = engine.sample_rate();
    let mut input = vec![0.0f32; b * DEVICE_CHANNELS];
    let mut output = vec![0.0f32; b * oc];
    // Following the output device's clock: the processed stream is played
    // a touch faster or slower (at most 0.5 %, under 9 cents) so the queue
    // stays at its target. Correcting by a frame now and then, as before,
    // could follow at most ~0.02 % of drift: with two devices further
    // apart than that (VB-Cable and a headset, say) the queue grew for
    // minutes, then had to be cut, and kept being cut.
    let mut stretch = crate::stretch::Stretch::new(oc, b);
    let mut stretched = vec![0.0f32; crate::stretch::Stretch::max_out(b) * oc];
    let mut queue_avg: Option<f64> = None;
    let mut enabled = cfg.enabled;
    let mut last_active = layout_detect::ChannelSet::EMPTY;
    let target = cfg.target_queue_blocks * b;
    // Drift control: clock drift between devices is tiny (≈5 frames/s at
    // 100 ppm), so one frame of correction per ~100 ms window is plenty.
    // It steers the window's *lowest* queue level — the real safety margin,
    // also for devices that pull in large bursts — and because it moves at
    // most one frame per window, a brief scheduling hiccup costs one frame.
    let window = ((0.1 * sr) / b as f32).ceil().max(4.0) as usize;
    let mut win_min = usize::MAX;
    let mut win_len = 0usize;
    // Far too much queued (start-up backlog, a device that stalled): skip a
    // fixed number of whole blocks sized to the excess — one short jump
    // instead of permanent extra latency. Bounded and rate-limited, so even
    // a backend that over-reports its queue can only cause a brief gap,
    // never silence.
    let mut skip_blocks = 0usize;
    let mut since_catch_up = usize::MAX / 2;
    let catch_up_every = window * 30; // ~3 s
    // Latency shown to the user: the lowest device report per window (some
    // servers report brief upward spikes when streams start or go idle).
    let mut lat_min = u64::MAX;
    let mut lat_len = 0usize;
    status.set_running(true);
    status.set_error(None);

    while !stop.load(Ordering::Relaxed) {
        while let Ok(cmd) = commands.pop() {
            match cmd {
                Command::Global(g) => engine.set_global(g),
                Command::Eq(mut boxed) => {
                    let old = engine.swap_eq(std::mem::take(&mut *boxed));
                    *boxed = old;
                    let _ = garbage.push(Garbage::Eq(boxed));
                }
                Command::Layout {
                    layout,
                    params,
                    mut filters,
                } => {
                    let new = std::mem::take(&mut *filters);
                    *filters = engine.install_layout(layout, params, new);
                    let _ = garbage.push(Garbage::Filters(filters));
                }
                Command::Hrtf { hrtf, mut filters } => {
                    let new = std::mem::take(&mut *filters);
                    let (old_h, old_f) = engine.install_hrtf(hrtf, new);
                    *filters = old_f;
                    let _ = garbage.push(Garbage::Hrtf(old_h, filters));
                }
                Command::StopUntilFormatChanges => engine.stop_until_format_changes(last_active),
                Command::Enabled(e) => {
                    enabled = e;
                    status.set_enabled(e);
                }
                Command::Reset => engine.reset(),
            }
        }

        match backend.read(&mut input) {
            Ok(()) => {}
            Err(BackendError::Disconnected(m)) => {
                status.add_xrun();
                status.set_error(Some(m));
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            Err(BackendError::Fatal(m)) => {
                status.set_error(Some(m));
                break;
            }
        }

        // Processing time (from here to handing the block on).
        let started = std::time::Instant::now();
        let out = &mut output[..b * oc];
        if enabled {
            let det = engine.process(&input, out);
            last_active = det.active;
            status.set_detection(det.layout, det.mono, det.nonstandard, det.active);
            status.set_stopped(engine.is_stopped());
            status.set_dynamic(engine.dynamic_band_gains_db());
            status.set_limiter_db(engine.limiter_reduction_db());
        } else {
            bypass(&input, out, oc);
        }
        status.set_meters(&input, out, oc);

        // Drift control (see above).
        let mut step = 1.0f64;
        let mut skip = false;
        since_catch_up = since_catch_up.saturating_add(1);
        if let Some(q) = backend.output_queue_frames() {
            if skip_blocks > 0 {
                skip_blocks -= 1;
                skip = true;
                status.add_adjustment();
            }
            // Averaged over about half a second: devices pull in bursts.
            let k = (b as f64 / (0.5 * f64::from(sr))).min(1.0);
            let avg = queue_avg.map_or(q as f64, |a| a + k * (q as f64 - a));
            queue_avg = Some(avg);
            let err = (avg - target as f64) / f64::from(sr);
            step = 1.0 + (err * DRIFT_PER_SEC).clamp(-MAX_DRIFT, MAX_DRIFT);
            win_min = win_min.min(q);
            win_len += 1;
            if win_len >= window {
                let low = win_min;
                win_min = usize::MAX;
                win_len = 0;
                // Only a real pile-up (far more than drift can build) is
                // cut, in one jump; drift itself is followed by `step`.
                let limit = target + (4 * b).max((0.15 * sr) as usize);
                if low > limit && since_catch_up >= catch_up_every {
                    skip_blocks = ((low - target) / b).min(window);
                    since_catch_up = 0;
                    queue_avg = None;
                }
            }
        }
        let frames = if skip {
            0
        } else {
            stretch.process(&output[..b * oc], step, &mut stretched)
        };
        lat_min = lat_min.min(backend.device_latency_us().unwrap_or(0));
        lat_len += 1;
        if lat_len >= window {
            let engine_us = (engine.latency_frames() as f64 / f64::from(sr) * 1e6) as u64;
            status.set_latency_us(engine_us + lat_min);
            lat_min = u64::MAX;
            lat_len = 0;
        }

        status.add_load((started.elapsed().as_secs_f64() * f64::from(sr) / b as f64) as f32);
        if let Some(n) = backend.device_underruns() {
            status.set_device_underruns(n);
        }
        if frames == 0 {
            status.add_block();
        } else if let Err(e) = backend.write(&stretched[..frames * oc]) {
            status.add_xrun();
            status.set_error(Some(e.to_string()));
            if matches!(e, BackendError::Fatal(_)) {
                break;
            }
        } else {
            status.add_block();
        }
    }
    status.set_running(false);
    backend
}

/// Processing off: front pair (plus centre) straight through.
fn bypass(input: &[f32], out: &mut [f32], oc: usize) {
    let frames = input.len() / DEVICE_CHANNELS;
    out.iter_mut().for_each(|s| *s = 0.0);
    for f in 0..frames {
        let i = &input[f * DEVICE_CHANNELS..(f + 1) * DEVICE_CHANNELS];
        let c = i[Channel::FrontCenter as usize] * std::f32::consts::FRAC_1_SQRT_2;
        out[f * oc] = i[0] + c;
        if oc > 1 {
            out[f * oc + 1] = i[1] + c;
        }
    }
}

#[cfg(test)]
mod tests;
