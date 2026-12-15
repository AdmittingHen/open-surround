// SPDX-License-Identifier: AGPL-3.0-only
//! Library side of `opensurround-render` (plan milestone M0): map WAV
//! channels onto the 12-channel device layout, run the [`Engine`] offline,
//! and analyse results for golden-file tests.

use std::sync::Arc;

use dsp_core::DEVICE_CHANNELS;
use hrtf::{HeadSize, HrtfSource, SofaHrtf, SphericalHead};
use layout_detect::{Channel, Layout};
use renderers::{Engine, EngineConfig, GlobalParams};

/// Default device-channel mapping for a WAV with `n` channels (WAVE
/// conventions; 5.1 uses back surrounds as in `KSAUDIO_SPEAKER_5POINT1`).
pub fn default_channel_map(n: usize) -> Option<Vec<Channel>> {
    use Channel::*;
    Some(match n {
        // A mono source reaches the device as identical FL/FR (OS behaviour).
        1 => vec![FrontLeft],
        2 => vec![FrontLeft, FrontRight],
        3 => vec![FrontLeft, FrontRight, FrontCenter],
        4 => vec![FrontLeft, FrontRight, BackLeft, BackRight],
        5 => vec![FrontLeft, FrontRight, FrontCenter, BackLeft, BackRight],
        6 => vec![FrontLeft, FrontRight, FrontCenter, Lfe, BackLeft, BackRight],
        7 => vec![
            FrontLeft,
            FrontRight,
            FrontCenter,
            Lfe,
            BackLeft,
            BackRight,
            SideLeft,
        ],
        8 => vec![
            FrontLeft,
            FrontRight,
            FrontCenter,
            Lfe,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
        ],
        10 => vec![
            FrontLeft,
            FrontRight,
            FrontCenter,
            Lfe,
            BackLeft,
            BackRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ],
        12 => Channel::ALL.to_vec(),
        _ => return None,
    })
}

/// Parse a channel name such as `FL`, `TFR` or `LFE`.
pub fn parse_channel(name: &str) -> Option<Channel> {
    Channel::ALL
        .iter()
        .copied()
        .find(|c| c.short_name().eq_ignore_ascii_case(name.trim()))
}

/// Pack planar `channels` into interleaved 12-channel device frames.
/// A single mono channel is duplicated to FL and FR (like an OS mixer would).
pub fn to_device(planar: &[Vec<f32>], map: &[Channel]) -> Vec<f32> {
    let frames = planar.first().map_or(0, Vec::len);
    let mut out = vec![0.0; frames * DEVICE_CHANNELS];
    let mono = planar.len() == 1;
    for (src, ch) in planar.iter().zip(map) {
        for (f, &s) in src.iter().enumerate() {
            out[f * DEVICE_CHANNELS + *ch as usize] = s;
            if mono {
                out[f * DEVICE_CHANNELS + Channel::FrontRight as usize] = s;
            }
        }
    }
    out
}

/// Which HRTF to use.
#[derive(Debug, Clone)]
pub enum HrtfChoice {
    Builtin(HeadSize),
    Sofa(std::path::PathBuf),
}

pub fn load_hrtf(choice: &HrtfChoice, sample_rate: f32) -> Result<Arc<dyn HrtfSource>, String> {
    Ok(match choice {
        HrtfChoice::Builtin(size) => Arc::new(SphericalHead::new(*size, sample_rate)),
        HrtfChoice::Sofa(path) => {
            Arc::new(SofaHrtf::open(path, sample_rate).map_err(|e| e.to_string())?)
        }
    })
}

/// One detected-layout change during a render.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutEvent {
    pub time_s: f32,
    pub layout: Option<Layout>,
    pub mono: bool,
    pub nonstandard: bool,
}

/// Result of an offline render.
#[derive(Debug, Clone)]
pub struct Rendered {
    /// Interleaved output.
    pub samples: Vec<f32>,
    pub channels: Vec<Channel>,
    pub events: Vec<LayoutEvent>,
    pub latency_frames: usize,
}

/// Render interleaved 12-channel `device` audio with `engine`. The tail is
/// padded so the full signal (plus latency) comes out.
pub fn render(engine: &mut Engine, device: &[f32]) -> Rendered {
    let b = engine.block_frames();
    let oc = engine.output_channels();
    let sr = engine.sample_rate();
    let frames = device.len() / DEVICE_CHANNELS;
    let total = (frames + engine.latency_frames()).div_ceil(b) * b;
    let mut padded = device.to_vec();
    padded.resize(total * DEVICE_CHANNELS, 0.0);
    let mut samples = vec![0.0; total * oc];
    let mut events: Vec<LayoutEvent> = Vec::new();
    for (k, (inp, out)) in padded
        .chunks_exact(b * DEVICE_CHANNELS)
        .zip(samples.chunks_exact_mut(b * oc))
        .enumerate()
    {
        let det = engine.process(inp, out);
        let ev = LayoutEvent {
            time_s: (k * b) as f32 / sr,
            layout: det.layout,
            mono: det.mono,
            nonstandard: det.nonstandard,
        };
        let changed = events.last().is_none_or(|last| {
            last.layout != ev.layout || last.mono != ev.mono || last.nonstandard != ev.nonstandard
        });
        if changed && k * b < frames {
            events.push(ev);
        }
    }
    Rendered {
        samples,
        channels: engine.output_layout(),
        events,
        latency_frames: engine.latency_frames(),
    }
}

/// Build an engine with the given settings.
pub fn make_engine(
    sample_rate: f32,
    hrtf: Arc<dyn HrtfSource>,
    global: GlobalParams,
    speakers: layout_detect::ChannelSet,
    latency: renderers::LatencyMode,
) -> Engine {
    let cfg = EngineConfig {
        sample_rate,
        latency,
        speakers,
    };
    Engine::new(cfg, hrtf, global)
}

/// Octave-band centre frequencies used by [`band_levels_db`].
pub const BANDS_HZ: [f32; 9] = [
    63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// Average level (dB) of `signal` in each octave band (Welch-averaged FFT).
/// Robust across platforms, so golden files compare levels, not samples.
pub fn band_levels_db(signal: &[f32], sample_rate: f32) -> Vec<f32> {
    const N: usize = 4096;
    let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(N);
    let mut power = vec![0.0f64; N / 2 + 1];
    let mut frames = 0usize;
    let window: Vec<f32> = (0..N)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos())
        .collect();
    let mut buf = vec![0.0f32; N];
    let mut spec = fft.make_output_vec();
    let mut start = 0;
    while start + N <= signal.len() {
        for i in 0..N {
            buf[i] = signal[start + i] * window[i];
        }
        fft.process(&mut buf, &mut spec).expect("fft sizes");
        for (p, c) in power.iter_mut().zip(&spec) {
            *p += f64::from(c.norm_sqr());
        }
        frames += 1;
        start += N / 2;
    }
    let frames = frames.max(1) as f64;
    BANDS_HZ
        .iter()
        .map(|&fc| {
            let (lo, hi) = (fc / std::f32::consts::SQRT_2, fc * std::f32::consts::SQRT_2);
            let bin = |f: f32| ((f / sample_rate * N as f32).round() as usize).min(N / 2);
            let sum: f64 = power[bin(lo)..=bin(hi).max(bin(lo))].iter().sum();
            (10.0 * (sum / frames).max(1e-20).log10()) as f32
        })
        .collect()
}

/// Deterministic pink-ish noise for test signals (xorshift + one-pole tilt).
pub fn test_noise(frames: usize, seed: u32, amp: f32) -> Vec<f32> {
    let mut s = seed.wrapping_mul(2_654_435_761).max(1);
    let mut lp = 0.0f32;
    (0..frames)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let w = (s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
            lp = 0.85 * lp + 0.15 * w;
            (0.5 * w + 2.0 * lp) * amp
        })
        .collect()
}
