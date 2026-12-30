// SPDX-License-Identifier: AGPL-3.0-only
//! Device streaming on top of cpal, used on Windows and macOS.
//!
//! * **Windows Standard mode**: apps play to a third-party virtual cable;
//!   we capture that cable's *render* endpoint with WASAPI loopback
//!   (cpal turns an input stream on an output device into loopback).
//! * **macOS**: apps play to the "Open Surround" device (BlackHole fork);
//!   we capture its input side.
//!
//! Processed audio goes to a real output device. Device callbacks only move
//! samples through lock-free rings; the engine runs on the runtime's audio
//! thread through [`runtime::Backend`].

pub mod cables;
#[cfg(windows)]
mod lowlat;
#[cfg(target_os = "macos")]
pub mod macos_procs;
#[cfg(target_os = "macos")]
mod macscreens;
#[cfg(target_os = "macos")]
pub mod mactap;
pub mod period;
#[cfg(windows)]
pub mod procloop;
pub mod realtime;
pub mod scream;
#[cfg(any(windows, target_os = "macos"))]
pub mod screens;
pub mod sessions;
#[cfg(windows)]
mod winscreens;
pub mod winvolume;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use dsp_core::DEVICE_CHANNELS;
use runtime::{Backend, BackendError};

/// Where the 12-channel input comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureSource {
    /// An input device (macOS: the Open Surround device).
    Input(String),
    /// Loopback of an output device (Windows: a virtual cable's playback side).
    Loopback(String),
    /// Scream network stream on this UDP port (Windows Advanced mode).
    Scream(u16),
}

impl CaptureSource {
    pub fn device_name(&self) -> &str {
        match self {
            CaptureSource::Input(n) | CaptureSource::Loopback(n) => n,
            CaptureSource::Scream(_) => "Scream",
        }
    }
}

/// A device as shown in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    /// Channels of the device's current (shared-mode) format.
    pub channels: u16,
    pub sample_rate: u32,
}

fn describe(d: &cpal::Device, output: bool) -> Option<DeviceInfo> {
    let cfg = if output {
        d.default_output_config().ok()?
    } else {
        d.default_input_config().ok()?
    };
    Some(DeviceInfo {
        name: d.to_string(),
        channels: cfg.channels(),
        sample_rate: cfg.sample_rate(),
    })
}

/// Output (playback) devices.
pub fn output_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|it| it.filter_map(|d| describe(&d, true)).collect())
        .unwrap_or_default()
}

/// Input (capture) devices.
pub fn input_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| it.filter_map(|d| describe(&d, false)).collect())
        .unwrap_or_default()
}

/// The system default output device's name.
pub fn default_output_name() -> Option<String> {
    cpal::default_host()
        .default_output_device()
        .map(|d| d.to_string())
}

fn find_device(name: &str, output: bool) -> Option<cpal::Device> {
    let host = cpal::default_host();
    let mut it: Box<dyn Iterator<Item = cpal::Device>> = if output {
        Box::new(host.output_devices().ok()?)
    } else {
        Box::new(host.input_devices().ok()?)
    };
    it.find(|d| d.to_string() == name)
}

/// Where each device channel lands in our 12-channel order
/// (FL FR FC LFE BL BR SL SR TFL TFR TBL TBR). Windows and macOS both
/// order surround channels this way for the common layouts.
pub fn channel_map(device_channels: usize) -> Vec<usize> {
    layout_detect::winmask::default_slots(device_channels)
}

/// Settings for one stream pair.
#[derive(Debug, Clone)]
pub struct CpalConfig {
    pub capture: CaptureSource,
    /// Real output device (`None` = system default, unless that is the
    /// capture device itself — then the first other device).
    pub output: Option<String>,
    pub sample_rate: u32,
    /// Engine block size in frames.
    pub block: usize,
    pub out_channels: usize,
}

/// Choose the engine sample rate for a capture source: the capture
/// device's current rate (Windows can't change a loopback rate; on macOS
/// the Open Surround device follows what apps play).
pub fn capture_rate(src: &CaptureSource) -> Option<u32> {
    capture_rate_impl(src)
}

/// Current rate of a playback device (per-app mixing runs at the rate of
/// the device apps play to).
/// The device processed audio plays on: the chosen one, else the system
/// default, else any, never the capture device itself.
fn resolve_output_device(
    output: Option<&str>,
    capture: &str,
) -> Result<cpal::Device, BackendError> {
    let host = cpal::default_host();
    if let Some(d) = output
        .filter(|n| *n != capture)
        .and_then(|n| find_device(n, true))
    {
        return Ok(d);
    }
    if let Some(d) = host
        .default_output_device()
        .filter(|d| d.to_string() != capture)
    {
        return Ok(d);
    }
    host.output_devices()
        .ok()
        .and_then(|mut it| it.find(|d| d.to_string() != capture))
        .ok_or_else(|| {
            BackendError::Disconnected(
                "no speakers or headphones found to send processed audio to".into(),
            )
        })
}

/// The sample rate of the device processed audio will play on (per-app
/// mixing runs at it: apps are captured at any rate, and the output then
/// needs no conversion).
pub fn playback_rate(output: Option<&str>, capture: &str) -> Option<u32> {
    resolve_output_device(output, capture)
        .ok()?
        .default_output_config()
        .ok()
        .map(|c| c.sample_rate())
}

pub fn output_rate(name: &str) -> Option<u32> {
    find_device(name, true)?
        .default_output_config()
        .ok()
        .map(|c| c.sample_rate())
}

fn capture_rate_impl(src: &CaptureSource) -> Option<u32> {
    if let CaptureSource::Scream(port) = src {
        return scream::probe(*port, Duration::from_millis(1500)).map(|f| f.sample_rate);
    }
    let d = find_device(src.device_name(), matches!(src, CaptureSource::Loopback(_)))?;
    let cfg = match src {
        CaptureSource::Loopback(_) => d.default_output_config().ok()?,
        CaptureSource::Input(_) | CaptureSource::Scream(_) => d.default_input_config().ok()?,
    };
    Some(cfg.sample_rate())
}

/// Channels the capture source carries (the "what it supports" display).
pub fn capture_channels(src: &CaptureSource) -> Option<u16> {
    if let CaptureSource::Scream(port) = src {
        return scream::probe(*port, Duration::from_millis(500)).map(|f| u16::from(f.channels));
    }
    let d = find_device(src.device_name(), matches!(src, CaptureSource::Loopback(_)))?;
    let cfg = match src {
        CaptureSource::Loopback(_) => d.default_output_config().ok()?,
        CaptureSource::Input(_) | CaptureSource::Scream(_) => d.default_input_config().ok()?,
    };
    Some(cfg.channels())
}

#[derive(Debug, Default)]
struct Shared {
    failed: AtomicBool,
    error: Mutex<Option<String>>,
    overflows: AtomicU64,
    underruns: AtomicU64,
    /// Device callbacks seen (input) — used to tell silence from no device.
    input_callbacks: AtomicU64,
    /// Device-side buffering reported by the stream timestamps (µs).
    in_device_us: AtomicU64,
    out_device_us: AtomicU64,
    /// Largest output callback seen (samples, all channels).
    out_callback_samples: AtomicU64,
    /// Glitches the device reported (the stream keeps running).
    glitches: AtomicU64,
}

/// Stream errors after which the stream carries on by itself.
fn is_glitch(kind: cpal::ErrorKind) -> bool {
    matches!(kind, cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged)
}

impl Shared {
    /// A stream reported a problem. A glitch (underrun/overrun) or an
    /// automatic reroute leaves the stream running; only real failures
    /// make the backend reopen the device. (Reopening on every glitch made
    /// one glitch cause the next, piling up delay.)
    fn stream_error(&self, what: &str, e: &cpal::Error) {
        if is_glitch(e.kind()) {
            self.glitches.fetch_add(1, Ordering::Relaxed);
        } else {
            self.fail(format!("{what}: {e}"));
        }
    }

    fn fail(&self, msg: String) {
        if let Ok(mut e) = self.error.lock() {
            e.get_or_insert(msg);
        }
        self.failed.store(true, Ordering::Release);
    }
}

struct Streams {
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Streams {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Live stream pair implementing [`Backend`].
pub struct CpalBackend {
    cfg: CpalConfig,
    shared: Arc<Shared>,
    input: Option<rtrb::Consumer<f32>>,
    output: Option<rtrb::Producer<f32>>,
    streams: Option<Streams>,
    scream: Option<ScreamRx>,
    output_name: String,
    out_capacity: usize,
    /// Lowest input backlog (frames) seen in the current window.
    in_min: usize,
    in_reads: usize,
    last_activity: u64,
    last_activity_at: Instant,
    /// No capture stream: apps are captured one by one elsewhere
    /// (per-app mixing); `cfg.capture` only names the device to avoid
    /// playing to.
    playback_only: bool,
    /// Playback only: how much output to keep queued (nothing else paces
    /// the mixer, so without this it would fill the whole ring: ~170 ms).
    pacer: Pacer,
    /// Windows: the low-latency output, when the device allows it.
    #[cfg(windows)]
    lowlat: Option<lowlat::LowLatencyOut>,
    /// Windows: silence playing to the cable at its shortest period, so
    /// apps' audio reaches us in small steps.
    #[cfg(windows)]
    cable_fast: Option<lowlat::LowLatencyOut>,
    /// Windows: why our own output couldn't be used (shown on the Device
    /// screen).
    #[cfg(windows)]
    output_note: Option<String>,
}

/// What [`Pacer::wait_until_fits`] needs to know about the output.
pub struct Paced<Q, F> {
    /// Frames queued for the device now.
    pub queued: Q,
    /// Device underruns so far.
    pub underruns: u64,
    /// Largest device callback (frames; 0 if none yet).
    pub callback: usize,
    pub block: usize,
    pub rate: u32,
    /// Frames about to be written.
    pub frames: usize,
    /// The device failed.
    pub failed: F,
}

/// How much output a playback-only stream keeps queued: one device
/// callback's worth plus a cushion of engine blocks. The cushion grows by a
/// block each time the device runs dry, and shrinks again only after ten
/// calm minutes. (Shrinking sooner means finding the edge again by running
/// dry, which is an audible click, to save 2–3 ms.)
#[derive(Debug, Clone)]
pub struct Pacer {
    margin: usize,
    seen_underruns: u64,
    calm_since: Instant,
    started: Instant,
}

impl Pacer {
    pub const MIN_MARGIN: usize = 2;
    pub const MAX_MARGIN: usize = 12;
    const CALM: Duration = Duration::from_secs(600);
    /// Underruns while the stream starts up don't count.
    const SETTLE: Duration = Duration::from_millis(1000);

    pub fn new(now: Instant) -> Self {
        Self {
            margin: Self::MIN_MARGIN,
            seen_underruns: 0,
            calm_since: now,
            started: now,
        }
    }

    /// Cushion in blocks.
    pub fn margin(&self) -> usize {
        self.margin
    }

    /// Account for the device's underrun count so far.
    pub fn update(&mut self, underruns: u64, now: Instant) {
        if underruns > self.seen_underruns {
            self.seen_underruns = underruns;
            if now.duration_since(self.started) >= Self::SETTLE {
                self.margin = (self.margin + 1).min(Self::MAX_MARGIN);
            }
            self.calm_since = now;
        } else if now.duration_since(self.calm_since) >= Self::CALM
            && self.margin > Self::MIN_MARGIN
        {
            self.margin -= 1;
            self.calm_since = now;
        }
    }

    /// Wait until `p.frames` more fit under the target (false: the device
    /// stopped taking audio before `deadline`, or failed).
    pub fn wait_until_fits<Q: Fn() -> usize, F: Fn() -> bool>(
        &mut self,
        p: &Paced<Q, F>,
        deadline: Instant,
    ) -> bool {
        self.update(p.underruns, Instant::now());
        let target = self
            .target_frames(p.callback, p.block, p.rate)
            .max(p.frames);
        while (p.queued)() + p.frames > target {
            if Instant::now() > deadline || (p.failed)() {
                return false;
            }
            std::thread::sleep(Duration::from_micros(250));
        }
        true
    }

    /// Frames to keep queued, given the device's callback size (frames,
    /// 0 if not known yet) and the engine block.
    pub fn target_frames(&self, callback: usize, block: usize, rate: u32) -> usize {
        // Until the first callback, assume the usual 10 ms period.
        let callback = if callback == 0 {
            rate as usize / 100
        } else {
            callback
        };
        callback.max(block) + self.margin * block
    }
}

struct ScreamRx {
    state: Arc<scream::ReceiverState>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for ScreamRx {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl std::fmt::Debug for CpalBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CpalBackend")
            .field("cfg", &self.cfg)
            .field("output", &self.output_name)
            .finish_non_exhaustive()
    }
}

impl CpalBackend {
    pub fn open(cfg: CpalConfig) -> Result<Self, BackendError> {
        Self::open_with(cfg, false)
    }

    /// Playback only (per-app mixing): `cfg.capture` is the device apps play
    /// to, never used as the output.
    pub fn playback_only(cfg: CpalConfig) -> Result<Self, BackendError> {
        Self::open_with(cfg, true)
    }

    fn open_with(cfg: CpalConfig, playback_only: bool) -> Result<Self, BackendError> {
        realtime::keep_process_responsive();
        let mut me = Self {
            playback_only,
            cfg,
            shared: Arc::new(Shared::default()),
            input: None,
            output: None,
            streams: None,
            scream: None,
            output_name: String::new(),
            out_capacity: 0,
            in_min: usize::MAX,
            in_reads: 0,
            last_activity: 0,
            last_activity_at: Instant::now(),
            pacer: Pacer::new(Instant::now()),
            #[cfg(windows)]
            lowlat: None,
            #[cfg(windows)]
            cable_fast: None,
            #[cfg(windows)]
            output_note: None,
        };
        me.connect()?;
        Ok(me)
    }

    /// Input frames dropped because the engine fell behind.
    pub fn overflows(&self) -> u64 {
        self.shared.overflows.load(Ordering::Relaxed)
    }

    /// Output callbacks that found no processed audio ready.
    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    fn resolve_output(&self) -> Result<cpal::Device, BackendError> {
        resolve_output_device(self.cfg.output.as_deref(), self.cfg.capture.device_name())
    }

    fn connect(&mut self) -> Result<(), BackendError> {
        self.streams = None;
        self.scream = None;
        #[cfg(windows)]
        {
            self.lowlat = None;
            self.cable_fast = None;
            self.output_note = None;
        }
        self.shared = Arc::new(Shared::default());
        let out_dev = self.resolve_output()?;
        self.output_name = out_dev.to_string();
        let out_format = out_dev
            .default_output_config()
            .map(|c| c.sample_format())
            .unwrap_or(SampleFormat::F32);
        // (Linux runs this backend only for checks and tests, through ALSA's
        // PulseAudio/PipeWire plugins, which glitch with tiny periods: ask
        // for 10 ms there. Windows and macOS take one engine block.)
        let out_frames = if cfg!(target_os = "linux") {
            self.cfg.block.max(self.cfg.sample_rate as usize / 100)
        } else {
            self.cfg.block
        };
        let out_buffer = out_dev
            .default_output_config()
            .map(|c| buffer_for(c.buffer_size(), out_frames))
            .unwrap_or_default();

        let rate = self.cfg.sample_rate;
        let block = self.cfg.block;
        let out_cfg = StreamConfig {
            channels: self.cfg.out_channels as u16,
            sample_rate: rate,
            buffer_size: out_buffer,
        };

        // Rings hold ~170 ms at 48 kHz so devices that move audio in large
        // bursts never overflow them. Capacity adds no latency: the runtime
        // keeps the output queue's low point near one block.
        let ring_frames = (64 * block).max(8192);
        let (in_prod, in_cons) = rtrb::RingBuffer::<f32>::new(ring_frames * DEVICE_CHANNELS);
        let out_capacity = ring_frames * self.cfg.out_channels;
        let (out_prod, out_cons) = rtrb::RingBuffer::<f32>::new(out_capacity);
        self.out_capacity = out_capacity;

        // Capture side: a device stream, or the Scream network receiver.
        let mut device_input = None;
        match &self.cfg.capture {
            _ if self.playback_only => {}
            CaptureSource::Scream(port) => {
                let state = Arc::new(scream::ReceiverState::default());
                let thread = scream::spawn(*port, rate, in_prod, state.clone())
                    .map_err(|e| BackendError::Disconnected(format!("Scream port {port}: {e}")))?;
                self.scream = Some(ScreamRx {
                    state,
                    thread: Some(thread),
                });
            }
            src => {
                let loopback = matches!(src, CaptureSource::Loopback(_));
                let in_dev = find_device(src.device_name(), loopback).ok_or_else(|| {
                    BackendError::Disconnected(format!("\"{}\" was not found", src.device_name()))
                })?;
                let in_default = if loopback {
                    in_dev.default_output_config()
                } else {
                    in_dev.default_input_config()
                }
                .map_err(|e| BackendError::Disconnected(format!("capture format: {e}")))?;
                let in_cfg = StreamConfig {
                    channels: in_default.channels(),
                    sample_rate: rate,
                    buffer_size: buffer_for(in_default.buffer_size(), block),
                };
                let map = channel_map(usize::from(in_default.channels()));
                device_input = Some((in_dev, in_cfg, in_default.sample_format(), map, in_prod));
            }
        }

        // Windows, per-app mixing: play at the device's shortest period when
        // it allows (much less delay); otherwise the regular output below.
        #[cfg(windows)]
        let (out_cons, out_prod) = {
            let mut cons = Some(out_cons);
            let mut prod = out_prod;
            if self.playback_only {
                match lowlat::start(
                    &out_dev.to_string(),
                    rate,
                    self.cfg.out_channels,
                    block,
                    cons.take().expect("ring"),
                    self.shared.clone(),
                ) {
                    Ok(l) => self.lowlat = Some(l),
                    Err((why, back)) => {
                        self.output_note = Some(why);
                        cons = Some(back.unwrap_or_else(|| {
                            // The ring was lost with a failed start: a new one.
                            let (p, c) = rtrb::RingBuffer::<f32>::new(out_capacity);
                            prod = p;
                            c
                        }));
                    }
                }
                // The cable apps play to, at a short period too (whichever
                // output we got).
                self.cable_fast = lowlat::keep_fast(self.cfg.capture.device_name(), rate, block);
            }
            (cons, prod)
        };
        #[cfg(not(windows))]
        let out_cons = Some(out_cons);

        let shared = self.shared.clone();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        // Streams are not Send on every platform: own them on one thread.
        let thread = std::thread::Builder::new()
            .name("opensurround-devices".into())
            .spawn(move || {
                let built = (|| -> Result<Vec<cpal::Stream>, String> {
                    let mut streams = Vec::new();
                    if let Some((dev, cfg, fmt, map, prod)) = device_input {
                        let input = build_input(&dev, &cfg, fmt, map, prod, &shared)?;
                        input.play().map_err(|e| format!("start capture: {e}"))?;
                        streams.push(input);
                    }
                    if let Some(out_cons) = out_cons {
                        let output =
                            build_output(&out_dev, &out_cfg, out_format, out_cons, &shared)?;
                        output.play().map_err(|e| format!("start playback: {e}"))?;
                        streams.push(output);
                    }
                    Ok(streams)
                })();
                match built {
                    Ok(streams) => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = stop_rx.recv();
                        drop(streams);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| BackendError::Fatal(format!("thread: {e}")))?;
        let streams = Streams {
            stop: stop_tx,
            thread: Some(thread),
        };
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(BackendError::Disconnected(e)),
            Err(_) => return Err(BackendError::Disconnected("device start timed out".into())),
        }
        self.streams = Some(streams);
        self.input = Some(in_cons);
        self.output = Some(out_prod);
        Ok(())
    }

    fn check(&mut self) -> Result<(), BackendError> {
        if self.shared.failed.load(Ordering::Acquire) {
            let msg = self
                .shared
                .error
                .lock()
                .ok()
                .and_then(|e| e.clone())
                .unwrap_or_else(|| "device error".into());
            // Try to reconnect once now; the host retries after errors.
            self.input = None;
            self.output = None;
            if self.connect().is_err() {
                return Err(BackendError::Disconnected(msg));
            }
        }
        if self.input.is_none() {
            self.connect()?;
        }
        Ok(())
    }
}

/// Ask for device buffers of about one engine block when the device allows
/// it (keeps latency near the 10 ms goal); otherwise use its default.
fn buffer_for(range: &cpal::SupportedBufferSize, block: usize) -> cpal::BufferSize {
    match *range {
        cpal::SupportedBufferSize::Range { min, max } => {
            let want = u32::try_from(block).unwrap_or(u32::MAX);
            cpal::BufferSize::Fixed(want.clamp(min, max.max(min)))
        }
        cpal::SupportedBufferSize::Unknown => cpal::BufferSize::Default,
    }
}

fn build_input(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    format: SampleFormat,
    map: Vec<usize>,
    prod: rtrb::Producer<f32>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, String> {
    match format {
        SampleFormat::I16 => input_stream::<i16>(dev, cfg, map, prod, shared),
        SampleFormat::I32 => input_stream::<i32>(dev, cfg, map, prod, shared),
        SampleFormat::U16 => input_stream::<u16>(dev, cfg, map, prod, shared),
        _ => input_stream::<f32>(dev, cfg, map, prod, shared),
    }
}

fn input_stream<T>(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    map: Vec<usize>,
    mut prod: rtrb::Producer<f32>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let ch = usize::from(cfg.channels);
    let s1 = shared.clone();
    let s2 = shared.clone();
    dev.build_input_stream::<T, _, _>(
        *cfg,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            s1.input_callbacks.fetch_add(1, Ordering::Relaxed);
            let ts = info.timestamp();
            let us = ts.callback.duration_since(ts.capture).as_micros();
            s1.in_device_us
                .store(u64::try_from(us).unwrap_or(0), Ordering::Relaxed);
            let mut frame = [0.0f32; DEVICE_CHANNELS];
            for f in data.chunks_exact(ch) {
                if prod.slots() < DEVICE_CHANNELS {
                    s1.overflows.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                frame.fill(0.0);
                for (s, &dst) in f.iter().zip(&map) {
                    frame[dst] = f32::from_sample(*s);
                }
                for &v in &frame {
                    let _ = prod.push(v);
                }
            }
        },
        move |e| s2.stream_error("capture", &e),
        Some(Duration::from_secs(5)),
    )
    .map_err(|e| format!("open capture \"{dev}\": {e}"))
}

fn build_output(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    format: SampleFormat,
    cons: rtrb::Consumer<f32>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, String> {
    match format {
        SampleFormat::I16 => output_stream::<i16>(dev, cfg, cons, shared),
        SampleFormat::I32 => output_stream::<i32>(dev, cfg, cons, shared),
        SampleFormat::U16 => output_stream::<u16>(dev, cfg, cons, shared),
        _ => output_stream::<f32>(dev, cfg, cons, shared),
    }
}

fn output_stream<T>(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    mut cons: rtrb::Consumer<f32>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let s1 = shared.clone();
    let s2 = shared.clone();
    dev.build_output_stream::<T, _, _>(
        *cfg,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            s1.out_callback_samples
                .fetch_max(data.len() as u64, Ordering::Relaxed);
            let ts = info.timestamp();
            let us = ts.playback.duration_since(ts.callback).as_micros();
            s1.out_device_us
                .store(u64::try_from(us).unwrap_or(0), Ordering::Relaxed);
            let n = cons.slots().min(data.len());
            if n < data.len() {
                s1.underruns.fetch_add(1, Ordering::Relaxed);
            }
            if let Ok(chunk) = cons.read_chunk(n) {
                let (a, b) = chunk.as_slices();
                for (d, s) in data.iter_mut().zip(a.iter().chain(b)) {
                    *d = T::from_sample(*s);
                }
                chunk.commit_all();
            }
            for d in &mut data[n..] {
                *d = T::EQUILIBRIUM;
            }
        },
        move |e| s2.stream_error("playback", &e),
        Some(Duration::from_secs(5)),
    )
    .map_err(|e| format!("open playback \"{dev}\": {e}"))
}

impl Backend for CpalBackend {
    fn name(&self) -> String {
        #[cfg(windows)]
        if self.playback_only {
            // Shown on the Device screen: which periods are in use, and why
            // not shorter.
            let ms = |p: u32| f64::from(p) * 1000.0 / f64::from(self.cfg.sample_rate.max(1));
            let out = match (&self.lowlat, &self.output_note) {
                (Some(l), _) => match &l.short_period {
                    Ok(()) => format!("low latency, {:.1} ms period", ms(l.period)),
                    Err(why) => format!("{:.1} ms period: {why}", ms(l.period)),
                },
                (None, Some(why)) => format!("regular output: {why}"),
                (None, None) => "regular output".into(),
            };
            let cable = self
                .cable_fast
                .as_ref()
                .map(|c| format!(" · cable at {:.1} ms", ms(c.period)))
                .unwrap_or_default();
            return format!(
                "{} → {} ({out}{cable})",
                self.cfg.capture.device_name(),
                self.output_name,
            );
        }
        format!("{} → {}", self.cfg.capture.device_name(), self.output_name)
    }

    fn sample_rate(&self) -> u32 {
        self.cfg.sample_rate
    }

    fn output_channels(&self) -> usize {
        self.cfg.out_channels
    }

    fn read(&mut self, buf: &mut [f32]) -> Result<(), BackendError> {
        self.check()?;
        if self.playback_only {
            buf.fill(0.0);
            return Ok(());
        }
        if self
            .scream
            .as_ref()
            .is_some_and(|rx| rx.state.rate_changed.load(Ordering::Acquire))
        {
            return Err(BackendError::Disconnected(
                "Scream changed its sample rate — use Restart audio on the Device screen".into(),
            ));
        }
        let frames = buf.len() / DEVICE_CHANNELS;
        let block_time =
            Duration::from_secs_f64(frames as f64 / f64::from(self.cfg.sample_rate.max(1)));
        // WASAPI loopback (and Scream with silence suppression) deliver
        // nothing while the source is silent. Wait for real audio as long as
        // the device is still calling back; once it has been quiet for
        // 100 ms, play silence at real-time pace to keep the output alive.
        let shared = self.shared.clone();
        let scream = self.scream.as_ref().map(|rx| rx.state.clone());
        let activity = || {
            shared.input_callbacks.load(Ordering::Relaxed)
                + scream
                    .as_ref()
                    .map_or(0, |st| st.packets.load(Ordering::Relaxed))
        };
        let Some(input) = self.input.as_mut() else {
            return Err(BackendError::Disconnected("not connected".into()));
        };
        let mut silent = false;
        while input.slots() < buf.len() {
            if shared.failed.load(Ordering::Acquire) {
                return Err(BackendError::Disconnected("capture stopped".into()));
            }
            let now = Instant::now();
            let act = activity();
            if act != self.last_activity {
                self.last_activity = act;
                self.last_activity_at = now;
            } else if now.duration_since(self.last_activity_at) > Duration::from_millis(100) {
                silent = true;
                break;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        if silent {
            std::thread::sleep(block_time);
        }
        let n = input.slots().min(buf.len()) / DEVICE_CHANNELS * DEVICE_CHANNELS;
        if let Ok(chunk) = input.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            buf[..a.len()].copy_from_slice(a);
            buf[a.len()..a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
        }
        buf[n..].fill(0.0);

        // Capture can hand over a backlog (at start, or after a hiccup) that
        // would otherwise stay queued as extra latency forever. If the input
        // never ran low during a ~100 ms window, drop the excess once.
        let backlog = input.slots() / DEVICE_CHANNELS;
        self.in_min = self.in_min.min(backlog);
        self.in_reads += 1;
        let window = (self.cfg.sample_rate as usize / 10 / frames.max(1)).max(4);
        if self.in_reads >= window {
            let keep = 2 * frames;
            if self.in_min > keep {
                let drop = (self.in_min - frames) * DEVICE_CHANNELS;
                if let Ok(chunk) = input.read_chunk(drop) {
                    chunk.commit_all();
                }
            }
            self.in_min = usize::MAX;
            self.in_reads = 0;
        }
        Ok(())
    }

    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError> {
        // This runs on the audio thread: have Windows schedule it as pro
        // audio (once).
        realtime::ensure_pro_audio_thread();
        let Some(out) = self.output.as_mut() else {
            return Err(BackendError::Disconnected("not connected".into()));
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        if self.playback_only {
            // Keep only what's needed queued: wait until this block fits
            // under the target.
            let oc = self.cfg.out_channels.max(1);
            let shared = &self.shared;
            let capacity = self.out_capacity;
            let fits = self.pacer.wait_until_fits(
                &Paced {
                    queued: || (capacity - out.slots()) / oc,
                    underruns: shared.underruns.load(Ordering::Relaxed),
                    callback: shared.out_callback_samples.load(Ordering::Relaxed) as usize / oc,
                    block: self.cfg.block,
                    rate: self.cfg.sample_rate,
                    frames: buf.len() / oc,
                    failed: || shared.failed.load(Ordering::Acquire),
                },
                deadline,
            );
            if !fits {
                return Err(BackendError::Disconnected("playback stalled".into()));
            }
        }
        while out.slots() < buf.len() {
            if Instant::now() > deadline || self.shared.failed.load(Ordering::Acquire) {
                return Err(BackendError::Disconnected("playback stalled".into()));
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        if let Ok(mut chunk) = out.write_chunk(buf.len()) {
            let (a, b) = chunk.as_mut_slices();
            let split = a.len();
            a.copy_from_slice(&buf[..split]);
            b.copy_from_slice(&buf[split..]);
            chunk.commit_all();
        }
        Ok(())
    }

    fn device_underruns(&mut self) -> Option<u64> {
        Some(self.underruns())
    }

    fn output_queue_frames(&mut self) -> Option<usize> {
        let out = self.output.as_ref()?;
        Some((self.out_capacity - out.slots()) / self.cfg.out_channels.max(1))
    }

    fn device_latency_us(&mut self) -> Option<u64> {
        let rate = f64::from(self.cfg.sample_rate.max(1));
        let queued_out = self.output_queue_frames()? as f64 / rate * 1e6;
        let queued_in = self.input.as_ref()?.slots() as f64 / DEVICE_CHANNELS as f64 / rate * 1e6;
        Some(
            queued_out as u64
                + queued_in as u64
                + self.shared.in_device_us.load(Ordering::Relaxed)
                + self.shared.out_device_us.load(Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glitches_do_not_reopen_the_device() {
        let shared = Shared::default();
        shared.stream_error("playback", &cpal::ErrorKind::Xrun.into());
        shared.stream_error("playback", &cpal::ErrorKind::DeviceChanged.into());
        assert!(!shared.failed.load(Ordering::Relaxed));
        assert_eq!(shared.glitches.load(Ordering::Relaxed), 2);
        shared.stream_error("playback", &cpal::ErrorKind::DeviceNotAvailable.into());
        assert!(shared.failed.load(Ordering::Relaxed));
    }

    #[test]
    fn playback_keeps_only_a_callback_and_a_cushion_queued() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        // 10 ms callbacks at 48 kHz, 128-frame blocks: 480 + 2 × 128.
        assert_eq!(p.target_frames(480, 128, 48_000), 736);
        // Unknown callback size: assume 10 ms.
        assert_eq!(p.target_frames(0, 128, 48_000), 736);
        // Underruns at start-up don't grow it.
        p.update(3, t0 + Duration::from_millis(100));
        assert_eq!(p.margin(), Pacer::MIN_MARGIN);
        // Later ones do, one block each time…
        p.update(4, t0 + Duration::from_secs(2));
        p.update(5, t0 + Duration::from_secs(3));
        assert_eq!(p.margin(), Pacer::MIN_MARGIN + 2);
        // …and only ten calm minutes give one back (not half a minute:
        // that would find the edge again by clicking).
        p.update(5, t0 + Duration::from_secs(60));
        assert_eq!(p.margin(), Pacer::MIN_MARGIN + 2);
        p.update(5, t0 + Duration::from_secs(604));
        assert_eq!(p.margin(), Pacer::MIN_MARGIN + 1);
        for k in 0..100 {
            p.update(6 + k, t0 + Duration::from_secs(610 + k));
        }
        assert_eq!(p.margin(), Pacer::MAX_MARGIN);
    }

    #[test]
    fn channel_maps_follow_os_order() {
        assert_eq!(channel_map(2), vec![0, 1]);
        assert_eq!(channel_map(4), vec![0, 1, 4, 5]);
        assert_eq!(channel_map(6), vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(channel_map(8), (0..8).collect::<Vec<_>>());
        assert_eq!(channel_map(12), (0..12).collect::<Vec<_>>());
        // More channels than we carry: keep the first 12.
        assert_eq!(channel_map(16).len(), 12);
    }

    #[test]
    fn buffer_requests_stay_in_range() {
        let r = cpal::SupportedBufferSize::Range {
            min: 256,
            max: 4096,
        };
        assert_eq!(buffer_for(&r, 128), cpal::BufferSize::Fixed(256));
        assert_eq!(buffer_for(&r, 512), cpal::BufferSize::Fixed(512));
        assert_eq!(
            buffer_for(&cpal::SupportedBufferSize::Unknown, 128),
            cpal::BufferSize::Default
        );
    }

    #[test]
    fn capture_source_names() {
        assert_eq!(
            CaptureSource::Loopback("CABLE Input".into()).device_name(),
            "CABLE Input"
        );
        assert_eq!(
            CaptureSource::Input("Open Surround".into()).device_name(),
            "Open Surround"
        );
    }
}
