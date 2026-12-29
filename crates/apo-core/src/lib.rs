// SPDX-License-Identifier: AGPL-3.0-only
//! Windows Direct mode (plan 5.1b): Open Surround runs inside the Windows
//! audio engine as an Audio Processing Object on the real output device.
//!
//! This crate is everything the APO does apart from COM: it is plain Rust,
//! built and tested on every OS. The Windows DLL (`apo-windows`) is a thin
//! COM shell around [`LiveProcessor`].
//!
//! * [`Processor`] adapts Windows' variable-size buffers (interleaved, in the
//!   endpoint's channel layout) to the engine's fixed 12-channel blocks.
//! * [`SharedConfig`] is how the app hands settings to the APO, which runs in
//!   `audiodg.exe` under another account and cannot read the user's profile.
//! * [`LiveProcessor`] swaps in rebuilt processors without blocking or
//!   allocating on the audio thread.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dsp_core::DEVICE_CHANNELS;
use eq::PresetKind;
use layout_detect::{Channel, ChannelSet, winmask};
use presets::Settings;
use renderers::{Engine, OutputMode};
use serde::{Deserialize, Serialize};

/// The endpoint format Windows negotiated with the APO (float32, in-place).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub sample_rate: u32,
    pub channels: usize,
    /// `WAVEFORMATEXTENSIBLE::dwChannelMask` (0 = unknown).
    pub mask: u32,
}

/// What the app writes for the APO to pick up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DirectConfig {
    /// Bumped on every write so the APO can tell a new config.
    pub revision: u64,
    pub settings: Settings,
    /// Dynamic preset chosen by the app (manual or Auto mode).
    pub preset: Option<PresetKind>,
}

/// Engine and buffering for one negotiated format.
pub struct Processor {
    engine: Engine,
    fmt: Format,
    block: usize,
    routes: Vec<Vec<(usize, f32)>>,
    /// Engine output channel `i` goes to device channel `out_map[i]`.
    out_map: Vec<Option<usize>>,
    enabled: bool,
    // Input side: 12-channel frames waiting for a full block.
    in_block: Vec<f32>,
    in_fill: usize,
    // Output side: processed device-layout frames, a ring.
    out_ring: Vec<f32>,
    out_read: usize,
    out_len: usize,
    engine_out: Vec<f32>,
}

impl Processor {
    /// Build for `fmt` (allocates; call off the audio thread).
    pub fn new(cfg: &DirectConfig, fmt: Format) -> Self {
        let mut settings = cfg.settings.clone();
        // On a real speaker endpoint, the speakers are what the endpoint has.
        let device_channels: Vec<Channel> = winmask::channels_of(fmt.mask, fmt.channels);
        if settings.global.output_mode == OutputMode::SurroundSpeakers && fmt.channels > 2 {
            settings.speaker_layout = speaker_name(&device_channels);
        }
        let (mut engine, _warning) = presets::build::build_engine(&settings, fmt.sample_rate);
        engine.set_eq(presets::build::eq_settings(&settings, cfg.preset));
        let block = engine.block_frames();
        let out_map = engine
            .output_layout()
            .into_iter()
            .map(|c| winmask::device_index(fmt.mask, fmt.channels, c))
            .collect();
        let oc = engine.output_channels();
        // Pre-fill one block of silence: the adapter's fixed latency.
        let ring_frames = 8 * block + 8192;
        let mut me = Self {
            engine,
            fmt,
            block,
            routes: winmask::input_routes(fmt.mask, fmt.channels),
            out_map,
            enabled: settings.enabled,
            in_block: vec![0.0; block * DEVICE_CHANNELS],
            in_fill: 0,
            out_ring: vec![0.0; ring_frames * fmt.channels],
            out_read: 0,
            out_len: 0,
            engine_out: vec![0.0; block * oc],
        };
        me.push_silence(block);
        me
    }

    pub fn format(&self) -> Format {
        self.fmt
    }

    /// Delay the adapter and engine add, in frames (`GetLatency`).
    pub fn latency_frames(&self) -> usize {
        self.block + self.engine.latency_frames()
    }

    fn ring_frames(&self) -> usize {
        self.out_ring.len() / self.fmt.channels
    }

    fn push_silence(&mut self, frames: usize) {
        let ch = self.fmt.channels;
        let cap = self.ring_frames();
        for _ in 0..frames.min(cap - self.out_len) {
            let w = (self.out_read + self.out_len) % cap;
            self.out_ring[w * ch..(w + 1) * ch].fill(0.0);
            self.out_len += 1;
        }
    }

    fn run_block(&mut self) {
        let ch = self.fmt.channels;
        let oc = self.engine_out.len() / self.block;
        if self.enabled {
            self.engine.process(&self.in_block, &mut self.engine_out);
        } else {
            // Processing off: front pair passes through.
            self.engine_out.fill(0.0);
            for f in 0..self.block {
                let i = &self.in_block[f * DEVICE_CHANNELS..];
                for o in 0..oc.min(2) {
                    self.engine_out[f * oc + o] = i[o];
                }
            }
        }
        let cap = self.ring_frames();
        for f in 0..self.block {
            if self.out_len == cap {
                // Host stopped draining; drop the oldest frame.
                self.out_read = (self.out_read + 1) % cap;
                self.out_len -= 1;
            }
            let w = (self.out_read + self.out_len) % cap;
            let dst = &mut self.out_ring[w * ch..(w + 1) * ch];
            dst.fill(0.0);
            for (o, slot) in self.out_map.iter().enumerate() {
                if let Some(d) = slot {
                    dst[*d] = self.engine_out[f * oc + o];
                }
            }
            self.out_len += 1;
        }
    }

    /// Process `frames` interleaved frames in the endpoint layout. `input`
    /// and `output` may alias in the caller (copy first); never allocates.
    pub fn process(&mut self, input: &[f32], output: &mut [f32], frames: usize) {
        // The Windows audio engine's thread: set flush-to-zero only while
        // we run, and hand its mode back afterwards.
        let _ftz = fpmode::NoDenormals::new();
        let ch = self.fmt.channels;
        for f in 0..frames {
            let src = &input[f * ch..(f + 1) * ch];
            let dst = &mut self.in_block
                [self.in_fill * DEVICE_CHANNELS..(self.in_fill + 1) * DEVICE_CHANNELS];
            dst.fill(0.0);
            for (c, route) in self.routes.iter().enumerate() {
                for &(slot, g) in route {
                    dst[slot] += src[c] * g;
                }
            }
            self.in_fill += 1;
            if self.in_fill == self.block {
                self.in_fill = 0;
                self.run_block();
            }
        }
        let cap = self.ring_frames();
        for f in 0..frames {
            let out = &mut output[f * ch..(f + 1) * ch];
            if self.out_len == 0 {
                out.fill(0.0);
                continue;
            }
            let r = self.out_read;
            out.copy_from_slice(&self.out_ring[r * ch..(r + 1) * ch]);
            self.out_read = (r + 1) % cap;
            self.out_len -= 1;
        }
    }
}

/// Layout name ("5.1", "7.1.4", …) for the speakers an endpoint has.
fn speaker_name(chs: &[Channel]) -> String {
    let set = ChannelSet::of(chs);
    let has = |c: Channel| set.contains(c);
    let tops = [
        Channel::TopFrontLeft,
        Channel::TopFrontRight,
        Channel::TopBackLeft,
        Channel::TopBackRight,
    ]
    .into_iter()
    .filter(|c| has(*c))
    .count();
    let surround = has(Channel::SideLeft) || has(Channel::BackLeft);
    let seven = has(Channel::SideLeft) && has(Channel::BackLeft);
    match (seven, surround, tops >= 4) {
        (true, _, true) => "7.1.4",
        (false, true, true) => "5.1.4",
        (true, _, false) => "7.1",
        (false, true, false) => "5.1",
        _ if has(Channel::Lfe) => "2.1",
        _ => "2.0",
    }
    .to_owned()
}

/// Settings handoff file. The app writes it; the APO polls it.
#[derive(Debug, Clone)]
pub struct SharedConfig {
    pub path: PathBuf,
}

impl SharedConfig {
    /// `%ProgramData%\OpenSurround\direct.json` on Windows; the given base
    /// elsewhere (tests).
    pub fn default_location() -> Self {
        let base = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Self {
            path: base.join("OpenSurround").join("direct.json"),
        }
    }

    pub fn write(&self, cfg: &DirectConfig) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(cfg).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, &self.path)
    }

    /// Read the config; defaults if missing or unreadable (the APO must
    /// always come up, even before the app has ever run).
    pub fn read(&self) -> DirectConfig {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice::<DirectConfig>(&b).ok())
            .map(|mut c| {
                c.settings = c.settings.sanitized();
                c
            })
            .unwrap_or_default()
    }

    /// Modification time, to notice changes cheaply.
    pub fn stamp(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok()
    }
}

/// Hand-over slots between the config thread and the audio thread.
#[derive(Default)]
pub struct Slots {
    incoming: Mutex<Option<Processor>>,
    outgoing: Mutex<Option<Processor>>,
}

/// The processor the audio thread runs, plus lock-free-ish swapping:
/// the audio thread only ever `try_lock`s, so it never waits.
pub struct LiveProcessor {
    current: Processor,
    slots: Arc<Slots>,
}

impl LiveProcessor {
    pub fn new(current: Processor) -> (Self, Arc<Slots>) {
        let slots = Arc::new(Slots::default());
        (
            Self {
                current,
                slots: slots.clone(),
            },
            slots,
        )
    }

    pub fn processor(&self) -> &Processor {
        &self.current
    }

    /// Audio thread: pick up a new processor if one is waiting, then process.
    pub fn process(&mut self, input: &[f32], output: &mut [f32], frames: usize) {
        if let (Ok(mut inc), Ok(mut out)) = (
            self.slots.incoming.try_lock(),
            self.slots.outgoing.try_lock(),
        ) && out.is_none()
            && let Some(new) = inc.take()
        {
            *out = Some(std::mem::replace(&mut self.current, new));
        }
        self.current.process(input, output, frames);
    }
}

impl Slots {
    /// Config thread: offer a new processor and free the retired one.
    /// Returns false if the previous offer hasn't been taken yet.
    pub fn offer(&self, p: Processor) -> bool {
        // The retired processor is dropped here, off the audio thread.
        self.offer_or_return(p).is_ok()
    }

    /// Like [`Slots::offer`], but hands the processor back if the previous
    /// offer is still waiting, so the caller can retry later.
    pub fn offer_or_return(&self, p: Processor) -> Result<(), Box<Processor>> {
        let retired = self.outgoing.lock().ok().and_then(|mut o| o.take());
        drop(retired);
        match self.incoming.lock() {
            Ok(mut inc) if inc.is_none() => {
                *inc = Some(p);
                Ok(())
            }
            _ => Err(Box::new(p)),
        }
    }

    /// Whether an offered processor is still waiting.
    pub fn pending(&self) -> bool {
        self.incoming.lock().map(|i| i.is_some()).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests;
