// SPDX-License-Identifier: AGPL-3.0-only
//! Lock-free status shared from the audio thread to the GUI.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use dsp_core::DEVICE_CHANNELS;
use layout_detect::{ChannelSet, Layout};

const NO_LAYOUT: u8 = u8::MAX;
pub const MAX_OUT: usize = 12;
pub const MAX_DYN: usize = 16;

fn store_f32(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

fn load_f32(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

/// Written by the audio thread with relaxed atomics; read by anyone.
#[derive(Debug)]
pub struct Status {
    running: AtomicBool,
    layout: AtomicU8,
    mono: AtomicBool,
    nonstandard: AtomicBool,
    stopped: AtomicBool,
    enabled: AtomicBool,
    active: AtomicU16,
    in_peak: [AtomicU32; DEVICE_CHANNELS],
    out_peak: [AtomicU32; MAX_OUT],
    out_channels: AtomicU8,
    dyn_gain: [AtomicU32; MAX_DYN],
    dyn_bands: AtomicU8,
    blocks: AtomicU64,
    xruns: AtomicU64,
    adjustments: AtomicU64,
    latency_us: AtomicU64,
    /// Processing time per block as a share of the block's duration: the
    /// worst lately (decays), and output callbacks that found nothing.
    load: AtomicU32,
    device_underruns: AtomicU64,
    sample_rate: AtomicU32,
    limiter_db: AtomicU32,
    /// System volume of the Open Surround device (linear gain), set by the
    /// app; the hosts follow it smoothly.
    master: AtomicU32,
    /// Set from the host thread only on error paths (never per block).
    error: Mutex<Option<String>>,
    backend: Mutex<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            running: AtomicBool::new(false),
            layout: AtomicU8::new(NO_LAYOUT),
            mono: AtomicBool::new(false),
            nonstandard: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            enabled: AtomicBool::new(true),
            active: AtomicU16::new(0),
            in_peak: std::array::from_fn(|_| AtomicU32::new(0)),
            out_peak: std::array::from_fn(|_| AtomicU32::new(0)),
            out_channels: AtomicU8::new(2),
            dyn_gain: std::array::from_fn(|_| AtomicU32::new(0)),
            dyn_bands: AtomicU8::new(0),
            blocks: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            adjustments: AtomicU64::new(0),
            latency_us: AtomicU64::new(0),
            load: AtomicU32::new(0),
            device_underruns: AtomicU64::new(0),
            sample_rate: AtomicU32::new(0),
            limiter_db: AtomicU32::new(0),
            master: AtomicU32::new(1.0f32.to_bits()),
            error: Mutex::new(None),
            backend: Mutex::new(String::new()),
        }
    }
}

/// A consistent-enough copy for the UI.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatusSnapshot {
    pub running: bool,
    pub layout: Option<Layout>,
    pub mono: bool,
    pub nonstandard: bool,
    pub stopped: bool,
    pub enabled: bool,
    pub active: ChannelSet,
    pub in_peak: [f32; DEVICE_CHANNELS],
    pub out_peak: Vec<f32>,
    pub dyn_gain_db: Vec<f32>,
    pub blocks: u64,
    pub xruns: u64,
    pub drift_adjustments: u64,
    pub latency_ms: f32,
    /// Worst recent processing time as a share of real time (1.0 = it
    /// takes as long to process a block as to play it: falling behind).
    pub load: f32,
    /// Times the output device found nothing ready to play.
    pub device_underruns: u64,
    pub sample_rate: u32,
    pub limiter_db: f32,
    pub error: Option<String>,
    pub backend: String,
}

impl Status {
    /// Follow the system volume of the Open Surround device: `gain` is
    /// linear (1.0 = unchanged, 0.0 = muted).
    pub fn set_master_volume(&self, gain: f32) {
        let g = if gain.is_finite() {
            gain.clamp(0.0, 4.0)
        } else {
            1.0
        };
        store_f32(&self.master, g);
    }

    pub fn master_volume(&self) -> f32 {
        load_f32(&self.master)
    }

    pub(crate) fn set_running(&self, v: bool) {
        self.running.store(v, Ordering::Relaxed);
    }

    pub(crate) fn set_detection(
        &self,
        layout: Option<Layout>,
        mono: bool,
        nonstandard: bool,
        active: ChannelSet,
    ) {
        let code = layout.map_or(NO_LAYOUT, |l| {
            Layout::ALL.iter().position(|x| *x == l).unwrap_or(0) as u8
        });
        self.layout.store(code, Ordering::Relaxed);
        self.mono.store(mono, Ordering::Relaxed);
        self.nonstandard.store(nonstandard, Ordering::Relaxed);
        self.active.store(active.0, Ordering::Relaxed);
    }

    pub(crate) fn set_stopped(&self, v: bool) {
        self.stopped.store(v, Ordering::Relaxed);
    }

    pub(crate) fn set_enabled(&self, v: bool) {
        self.enabled.store(v, Ordering::Relaxed);
    }

    /// Meters decay toward the new block peak (simple peak-hold release).
    pub(crate) fn set_meters(&self, input: &[f32], output: &[f32], out_ch: usize) {
        const DECAY: f32 = 0.85;
        let frames = input.len() / DEVICE_CHANNELS;
        for c in 0..DEVICE_CHANNELS {
            let mut p = 0.0f32;
            for f in 0..frames {
                p = p.max(input[f * DEVICE_CHANNELS + c].abs());
            }
            let old = load_f32(&self.in_peak[c]);
            store_f32(&self.in_peak[c], p.max(old * DECAY));
        }
        let n = out_ch.min(MAX_OUT);
        let frames = output.len() / out_ch.max(1);
        for c in 0..n {
            let mut p = 0.0f32;
            for f in 0..frames {
                p = p.max(output[f * out_ch + c].abs());
            }
            let old = load_f32(&self.out_peak[c]);
            store_f32(&self.out_peak[c], p.max(old * DECAY));
        }
        self.out_channels.store(n as u8, Ordering::Relaxed);
    }

    pub(crate) fn set_dynamic(&self, gains: impl Iterator<Item = f32>) {
        let mut n = 0;
        for (slot, g) in self.dyn_gain.iter().zip(gains) {
            store_f32(slot, g);
            n += 1;
        }
        self.dyn_bands.store(n as u8, Ordering::Relaxed);
    }

    pub(crate) fn add_block(&self) {
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn add_xrun(&self) {
        self.xruns.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn add_adjustment(&self) {
        self.adjustments.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_latency_us(&self, us: u64) {
        self.latency_us.store(us, Ordering::Relaxed);
    }

    pub(crate) fn set_sample_rate(&self, sr: u32) {
        self.sample_rate.store(sr, Ordering::Relaxed);
    }

    pub(crate) fn set_limiter_db(&self, db: f32) {
        store_f32(&self.limiter_db, db);
    }

    pub(crate) fn set_error(&self, e: Option<String>) {
        *self.error.lock().expect("status lock") = e;
    }

    /// One block took `share` of its own duration to process.
    pub(crate) fn add_load(&self, share: f32) {
        // Worst lately: jumps up, eases down over a few seconds.
        let old = load_f32(&self.load);
        store_f32(&self.load, share.max(old * 0.998));
    }

    pub(crate) fn set_device_underruns(&self, n: u64) {
        self.device_underruns.store(n, Ordering::Relaxed);
    }

    pub(crate) fn set_backend(&self, name: String) {
        *self.backend.lock().expect("status lock") = name;
    }

    pub fn snapshot(&self) -> StatusSnapshot {
        let code = self.layout.load(Ordering::Relaxed);
        let n = usize::from(self.out_channels.load(Ordering::Relaxed)).min(MAX_OUT);
        let d = usize::from(self.dyn_bands.load(Ordering::Relaxed)).min(MAX_DYN);
        StatusSnapshot {
            running: self.running.load(Ordering::Relaxed),
            layout: (code != NO_LAYOUT).then(|| Layout::ALL[usize::from(code).min(11)]),
            mono: self.mono.load(Ordering::Relaxed),
            nonstandard: self.nonstandard.load(Ordering::Relaxed),
            stopped: self.stopped.load(Ordering::Relaxed),
            enabled: self.enabled.load(Ordering::Relaxed),
            active: ChannelSet(self.active.load(Ordering::Relaxed)),
            in_peak: std::array::from_fn(|i| load_f32(&self.in_peak[i])),
            out_peak: (0..n).map(|i| load_f32(&self.out_peak[i])).collect(),
            dyn_gain_db: (0..d).map(|i| load_f32(&self.dyn_gain[i])).collect(),
            blocks: self.blocks.load(Ordering::Relaxed),
            xruns: self.xruns.load(Ordering::Relaxed),
            drift_adjustments: self.adjustments.load(Ordering::Relaxed),
            latency_ms: self.latency_us.load(Ordering::Relaxed) as f32 / 1000.0,
            load: load_f32(&self.load),
            device_underruns: self.device_underruns.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            limiter_db: load_f32(&self.limiter_db),
            error: self.error.lock().expect("status lock").clone(),
            backend: self.backend.lock().expect("status lock").clone(),
        }
    }
}
