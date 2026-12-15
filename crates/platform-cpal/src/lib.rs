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
pub mod sessions;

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
}

impl CaptureSource {
    pub fn device_name(&self) -> &str {
        match self {
            CaptureSource::Input(n) | CaptureSource::Loopback(n) => n,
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
    match device_channels {
        1 => vec![0],
        2 => vec![0, 1],
        3 => vec![0, 1, 2],
        // Quad: FL FR BL BR.
        4 => vec![0, 1, 4, 5],
        // 5.0: FL FR FC BL BR.
        5 => vec![0, 1, 2, 4, 5],
        n => (0..n.min(DEVICE_CHANNELS)).collect(),
    }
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
    let d = find_device(src.device_name(), matches!(src, CaptureSource::Loopback(_)))?;
    let cfg = match src {
        CaptureSource::Loopback(_) => d.default_output_config().ok()?,
        CaptureSource::Input(_) => d.default_input_config().ok()?,
    };
    Some(cfg.sample_rate())
}

/// Channels the capture source carries (the "what it supports" display).
pub fn capture_channels(src: &CaptureSource) -> Option<u16> {
    let d = find_device(src.device_name(), matches!(src, CaptureSource::Loopback(_)))?;
    let cfg = match src {
        CaptureSource::Loopback(_) => d.default_output_config().ok()?,
        CaptureSource::Input(_) => d.default_input_config().ok()?,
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
}

impl Shared {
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
    output_name: String,
    out_capacity: usize,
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
        let mut me = Self {
            cfg,
            shared: Arc::new(Shared::default()),
            input: None,
            output: None,
            streams: None,
            output_name: String::new(),
            out_capacity: 0,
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
        let capture = self.cfg.capture.device_name();
        let host = cpal::default_host();
        if let Some(d) = self
            .cfg
            .output
            .as_deref()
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

    fn connect(&mut self) -> Result<(), BackendError> {
        self.streams = None;
        self.shared = Arc::new(Shared::default());
        let loopback = matches!(self.cfg.capture, CaptureSource::Loopback(_));
        let in_dev = find_device(self.cfg.capture.device_name(), loopback).ok_or_else(|| {
            BackendError::Disconnected(format!(
                "\"{}\" was not found",
                self.cfg.capture.device_name()
            ))
        })?;
        let out_dev = self.resolve_output()?;
        self.output_name = out_dev.to_string();

        let in_default = if loopback {
            in_dev.default_output_config()
        } else {
            in_dev.default_input_config()
        }
        .map_err(|e| BackendError::Disconnected(format!("capture format: {e}")))?;
        let in_channels = in_default.channels();
        let in_buffer = buffer_for(in_default.buffer_size(), self.cfg.block);
        let out_buffer = out_dev
            .default_output_config()
            .map(|c| buffer_for(c.buffer_size(), self.cfg.block))
            .unwrap_or_default();
        let in_format = in_default.sample_format();
        let out_format = out_dev
            .default_output_config()
            .map(|c| c.sample_format())
            .unwrap_or(SampleFormat::F32);

        let rate = self.cfg.sample_rate;
        let block = self.cfg.block;
        let in_cfg = StreamConfig {
            channels: in_channels,
            sample_rate: rate,
            buffer_size: in_buffer,
        };
        let out_cfg = StreamConfig {
            channels: self.cfg.out_channels as u16,
            sample_rate: rate,
            buffer_size: out_buffer,
        };

        // Rings sized for ~16 blocks: plenty of slack, little latency (the
        // runtime keeps the output queue near its target).
        let (in_prod, in_cons) = rtrb::RingBuffer::<f32>::new(16 * block * DEVICE_CHANNELS);
        let out_capacity = 16 * block * self.cfg.out_channels;
        let (out_prod, out_cons) = rtrb::RingBuffer::<f32>::new(out_capacity);
        self.out_capacity = out_capacity;

        let shared = self.shared.clone();
        let map = channel_map(usize::from(in_channels));
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        // Streams are not Send on every platform: own them on one thread.
        let thread = std::thread::Builder::new()
            .name("opensurround-devices".into())
            .spawn(move || {
                let built = (|| -> Result<(cpal::Stream, cpal::Stream), String> {
                    let input = build_input(&in_dev, &in_cfg, in_format, map, in_prod, &shared)?;
                    let output = build_output(&out_dev, &out_cfg, out_format, out_cons, &shared)?;
                    input.play().map_err(|e| format!("start capture: {e}"))?;
                    output.play().map_err(|e| format!("start playback: {e}"))?;
                    Ok((input, output))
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
        move |e| s2.fail(format!("capture: {e}")),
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
        move |e| s2.fail(format!("playback: {e}")),
        Some(Duration::from_secs(5)),
    )
    .map_err(|e| format!("open playback \"{dev}\": {e}"))
}

impl Backend for CpalBackend {
    fn name(&self) -> String {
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
        let frames = buf.len() / DEVICE_CHANNELS;
        let block_time =
            Duration::from_secs_f64(frames as f64 / f64::from(self.cfg.sample_rate.max(1)));
        // Loopback delivers nothing while the cable is silent, so after two
        // blocks' worth of waiting we treat a missing block as silence and
        // keep the output clocked.
        let deadline = Instant::now() + 2 * block_time;
        let Some(input) = self.input.as_mut() else {
            return Err(BackendError::Disconnected("not connected".into()));
        };
        while input.slots() < buf.len() && Instant::now() < deadline {
            if self.shared.failed.load(Ordering::Acquire) {
                return Err(BackendError::Disconnected("capture stopped".into()));
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        let n = input.slots().min(buf.len()) / DEVICE_CHANNELS * DEVICE_CHANNELS;
        if let Ok(chunk) = input.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            buf[..a.len()].copy_from_slice(a);
            buf[a.len()..a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
        }
        buf[n..].fill(0.0);
        Ok(())
    }

    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError> {
        let Some(out) = self.output.as_mut() else {
            return Err(BackendError::Disconnected("not connected".into()));
        };
        let deadline = Instant::now() + Duration::from_millis(500);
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
