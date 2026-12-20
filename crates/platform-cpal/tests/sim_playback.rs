// SPDX-License-Identifier: AGPL-3.0-only
//! Per-app mixing into an output that only paces itself by how full its
//! buffer is (cpal on Windows and macOS). A simulated device takes 480
//! frames every 10 ms, like Windows' shared-mode audio. With the pacing the
//! mixer keeps about one device period plus a small cushion queued; without
//! it, the mixer runs ahead until the whole buffer is full (~170 ms: the
//! delay seen on Windows).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hrtf::{HeadSize, SphericalHead};
use layout_detect::Channel;
use platform_cpal::{Paced, Pacer};
use renderers::{Engine, EngineConfig, GlobalParams};
use runtime::{Backend, BackendError, EngineBuilder, Mix, MultiConfig, MultiHost};

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const PERIOD: usize = 480;
const OC: usize = 2;
const RING_FRAMES: usize = 8192;
const DEVICE_CHANNELS: usize = 12;

#[derive(Default)]
struct Device {
    underruns: AtomicU64,
    callbacks: AtomicU64,
    stop: AtomicBool,
    /// Queue levels (frames) seen just before each device period.
    levels: Mutex<Vec<usize>>,
    queued: AtomicUsize,
}

struct SimBackend {
    out: rtrb::Producer<f32>,
    device: Arc<Device>,
    pacer: Option<Pacer>,
    period: usize,
}

impl Backend for SimBackend {
    fn name(&self) -> String {
        "simulated device".into()
    }
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn output_channels(&self) -> usize {
        OC
    }
    fn read(&mut self, buf: &mut [f32]) -> Result<(), BackendError> {
        buf.fill(0.0);
        Ok(())
    }
    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError> {
        let deadline = Instant::now() + Duration::from_millis(500);
        if let Some(p) = &mut self.pacer {
            let out = &self.out;
            let fits = p.wait_until_fits(
                &Paced {
                    queued: || RING_FRAMES - out.slots() / OC,
                    underruns: self.device.underruns.load(Ordering::Relaxed),
                    callback: if self.device.callbacks.load(Ordering::Relaxed) > 0 {
                        self.period
                    } else {
                        0
                    },
                    block: BLOCK,
                    rate: RATE,
                    frames: buf.len() / OC,
                    failed: || false,
                },
                deadline,
            );
            if !fits {
                return Err(BackendError::Disconnected("playback stalled".into()));
            }
        }
        while self.out.slots() < buf.len() {
            if Instant::now() > deadline {
                return Err(BackendError::Disconnected("playback stalled".into()));
            }
            std::thread::sleep(Duration::from_micros(250));
        }
        if let Ok(mut chunk) = self.out.write_chunk(buf.len()) {
            let (a, b) = chunk.as_mut_slices();
            let split = a.len();
            a.copy_from_slice(&buf[..split]);
            b.copy_from_slice(&buf[split..]);
            chunk.commit_all();
        }
        self.device
            .queued
            .store(RING_FRAMES - self.out.slots() / OC, Ordering::Relaxed);
        Ok(())
    }
    fn output_queue_frames(&mut self) -> Option<usize> {
        Some(RING_FRAMES - self.out.slots() / OC)
    }
}

fn builder() -> EngineBuilder {
    Box::new(|| {
        Engine::new(
            EngineConfig::new(RATE as f32),
            Arc::new(SphericalHead::new(HeadSize::Medium, RATE as f32)),
            GlobalParams::default(),
        )
    })
}

/// Runs for `secs` with a device taking `period` frames per wake-up;
/// returns (median queued frames once settled, device underruns once
/// settled).
fn run(paced: bool, secs: u64, period: usize) -> (usize, u64) {
    // One at a time: each runs a real-time device and an (unoptimised)
    // engine, and small CI machines starve them when run together.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (out, mut cons) = rtrb::RingBuffer::<f32>::new(RING_FRAMES * OC);
    let device = Arc::new(Device::default());
    let d = device.clone();
    // The device: `period` frames per wake-up, on a steady clock.
    let tick = Duration::from_secs_f64(period as f64 / f64::from(RATE));
    let dev_thread = std::thread::spawn(move || {
        let start = Instant::now();
        let mut n = 0u32;
        while !d.stop.load(Ordering::Relaxed) {
            n += 1;
            let due = start + tick * n;
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            let have = cons.slots();
            d.levels.lock().expect("levels").push(have / OC);
            if have < period * OC {
                d.underruns.fetch_add(1, Ordering::Relaxed);
            }
            if let Ok(c) = cons.read_chunk(have.min(period * OC)) {
                c.commit_all();
            }
            d.callbacks.fetch_add(1, Ordering::Relaxed);
        }
    });
    let ctl = MultiHost::spawn(
        Box::new(SimBackend {
            out,
            device: device.clone(),
            pacer: paced.then(|| Pacer::new(Instant::now())),
            period,
        }),
        MultiConfig {
            sample_rate: RATE,
            block: BLOCK,
            output_mode: renderers::OutputMode::Headphones,
            output_layout: vec![Channel::FrontLeft, Channel::FrontRight],
            enabled: true,
        },
    );
    // An app topped up a little ahead of the mixer.
    let (mut prod, app) = rtrb::RingBuffer::<f32>::new(RATE as usize * DEVICE_CHANNELS);
    ctl.add_app(1, app, builder(), Mix::default());
    let start = Instant::now();
    let mut f = 0usize;
    let mut settled_underruns = None;
    let mut settled_from = 0;
    while start.elapsed() < Duration::from_secs(secs) {
        while prod.slots() > prod.buffer().capacity() - 2 * PERIOD * DEVICE_CHANNELS {
            for _ in 0..PERIOD {
                let v = 0.2 * (std::f32::consts::TAU * 330.0 * f as f32 / RATE as f32).sin();
                for c in 0..DEVICE_CHANNELS {
                    let _ = prod.push(if c < 2 { v } else { 0.0 });
                }
                f += 1;
            }
        }
        if settled_underruns.is_none() && start.elapsed() > Duration::from_secs(2) {
            settled_underruns = Some(device.underruns.load(Ordering::Relaxed));
            settled_from = device.levels.lock().expect("levels").len();
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(ctl);
    device.stop.store(true, Ordering::Relaxed);
    let _ = dev_thread.join();
    let mut levels = device.levels.lock().expect("levels")[settled_from..].to_vec();
    levels.sort_unstable();
    let median = levels[levels.len() / 2];
    let late = device.underruns.load(Ordering::Relaxed) - settled_underruns.unwrap_or(0);
    eprintln!(
        "{} ({period}-frame period): median queue {median} frames ({:.1} ms), {late} underruns once settled",
        if paced { "paced" } else { "unpaced" },
        median as f64 / f64::from(RATE) * 1000.0
    );
    (median, late)
}

/// Few underruns once settled. (Not checked on macOS: its CI machines
/// oversleep by many milliseconds, so the simulated device itself runs
/// unevenly; a real Core Audio device runs on a real-time thread.)
fn smooth(late: u64) {
    if !cfg!(target_os = "macos") {
        assert!(late <= 3, "{late} underruns once settled");
    }
}

#[test]
fn the_mixer_keeps_little_queued_for_a_period_based_device() {
    let (queued, late) = run(true, 5, PERIOD);
    // One period plus the cushion: ~15 ms on a calm machine. A busy one
    // (CI) may grow the cushion, but never past its cap (~45 ms), far
    // below the ~170 ms of the unpaced mixer.
    assert!(
        queued <= PERIOD + (Pacer::MAX_MARGIN + 1) * BLOCK,
        "queued {queued} frames"
    );
    assert!(queued >= PERIOD, "enough for a whole period ({queued})");
    smooth(late);
}

#[test]
fn without_pacing_the_whole_buffer_fills() {
    // What the Windows build did: ~170 ms queued.
    let (queued, _) = run(false, 3, PERIOD);
    assert!(queued > RING_FRAMES - 4 * PERIOD, "queued {queued} frames");
}

#[test]
fn a_short_device_period_keeps_even_less_queued() {
    // The Windows low-latency output: 128 frames (2.67 ms) per wake-up.
    let short = 128;
    let (queued, late) = run(true, 5, short);
    assert!(
        queued <= short + (Pacer::MAX_MARGIN + 1) * BLOCK,
        "queued {queued} frames"
    );
    assert!(queued >= short, "enough for a whole period ({queued})");
    smooth(late);
}
