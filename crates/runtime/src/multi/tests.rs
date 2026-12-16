// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::{Arc, Mutex};

use hrtf::{HeadSize, SphericalHead};
use renderers::{EngineConfig, GlobalParams};

use super::*;

/// Records what is written; stops the host after `blocks` writes.
struct Recorder {
    out: Arc<Mutex<Vec<f32>>>,
    left: usize,
}

impl Backend for Recorder {
    fn name(&self) -> String {
        "recorder".into()
    }
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn output_channels(&self) -> usize {
        2
    }
    fn read(&mut self, _: &mut [f32]) -> Result<(), BackendError> {
        Ok(())
    }
    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError> {
        if self.left == 0 {
            return Err(BackendError::Fatal("done".into()));
        }
        self.left -= 1;
        self.out.lock().expect("out").extend_from_slice(buf);
        // A little pacing so commands land before the run ends.
        std::thread::sleep(Duration::from_micros(300));
        Ok(())
    }
}

fn builder() -> EngineBuilder {
    Box::new(|| {
        Engine::new(
            EngineConfig::new(48_000.0),
            Arc::new(SphericalHead::new(HeadSize::Medium, 48_000.0)),
            GlobalParams {
                room_mix: 0.0,
                ..GlobalParams::default()
            },
        )
    })
}

fn cfg() -> MultiConfig {
    MultiConfig {
        sample_rate: 48_000,
        block: 128,
        output_mode: OutputMode::Headphones,
        output_layout: vec![Channel::FrontLeft, Channel::FrontRight],
        enabled: true,
    }
}

/// Stereo noise as 12-channel frames, ready in a ring.
fn app_input(frames: usize, amp: f32) -> rtrb::Consumer<f32> {
    let (mut p, c) = rtrb::RingBuffer::<f32>::new(frames * DEVICE_CHANNELS);
    let mut s = 12345u32;
    for _ in 0..frames {
        for ch in 0..DEVICE_CHANNELS {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let v = if ch < 2 {
                ((s >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * amp
            } else {
                0.0
            };
            p.push(v).expect("room");
        }
    }
    c
}

fn run(blocks: usize, setup: impl FnOnce(&MultiController)) -> Vec<f32> {
    let out = Arc::new(Mutex::new(Vec::new()));
    let ctl = MultiHost::spawn(
        Box::new(Recorder {
            out: out.clone(),
            left: blocks,
        }),
        cfg(),
    );
    setup(&ctl);
    // Wait for the run to end (the recorder stops it).
    for _ in 0..2000 {
        if !ctl.status().snapshot().running && out.lock().expect("out").len() >= blocks * 256 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(ctl);
    out.lock().expect("out").clone()
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum()
}

#[test]
fn an_app_is_rendered_and_mixed() {
    let out = run(1500, |c| {
        c.add_app(1, app_input(48_000, 0.4), builder(), Mix::default())
    });
    assert!(out.iter().all(|v| v.is_finite()));
    assert!(energy(&out) > 10.0, "app audible: {}", energy(&out));
}

#[test]
fn volume_zero_silences_an_app() {
    let out = run(1500, |c| {
        c.add_app(
            1,
            app_input(48_000, 0.4),
            builder(),
            Mix {
                volume: 0.0,
                passthrough: false,
            },
        )
    });
    assert!(energy(&out) < 1e-6, "silent: {}", energy(&out));
}

#[test]
fn passthrough_sends_the_app_unprocessed() {
    let out = run(1500, |c| {
        c.add_app(
            1,
            app_input(48_000, 0.2),
            builder(),
            Mix {
                volume: 1.0,
                passthrough: true,
            },
        )
    });
    // Pass-through keeps left and right independent (no HRTF crossfeed):
    // a left-only source would stay left; here both carry the same noise
    // level, so the ears match closely.
    let l: f32 = out.iter().step_by(2).map(|v| v * v).sum();
    let r: f32 = out.iter().skip(1).step_by(2).map(|v| v * v).sum();
    assert!(l > 1.0 && r > 1.0);
    assert!((l / r - 1.0).abs() < 0.2, "balanced: {l} vs {r}");
}

#[test]
fn removing_an_app_stops_its_sound() {
    let out = Arc::new(Mutex::new(Vec::new()));
    let ctl = MultiHost::spawn(
        Box::new(Recorder {
            out: out.clone(),
            left: 4000,
        }),
        cfg(),
    );
    ctl.add_app(7, app_input(480_000, 0.4), builder(), Mix::default());
    std::thread::sleep(Duration::from_millis(400));
    assert!(ctl.apps().snapshot().iter().any(|a| a.key == 7), "listed");
    ctl.remove_app(7);
    std::thread::sleep(Duration::from_millis(200));
    assert!(ctl.apps().snapshot().is_empty(), "removed");
    let before = out.lock().expect("out").len();
    std::thread::sleep(Duration::from_millis(200));
    let after = out.lock().expect("out").clone();
    // Allow the limiter look-ahead and HRTF tail to ring out.
    let tail = &after[before + 4096.min(after.len() - before)..];
    assert!(
        energy(tail) < 1e-6,
        "silent after removal: {}",
        energy(tail)
    );
}

#[test]
fn many_apps_are_capped_safely() {
    let out = run(800, |c| {
        for k in 0..(MAX_APPS as u32 + 4) {
            c.add_app(k, app_input(4800, 0.05), builder(), Mix::default());
        }
    });
    assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
}

#[test]
fn pass_through_maps_speaker_channels() {
    let layout = [
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
    ];
    let mut input = vec![0.0f32; DEVICE_CHANNELS];
    input[Channel::FrontCenter as usize] = 0.5;
    let mut out = vec![0.0f32; 3];
    pass_through(&input, &mut out, &layout, OutputMode::SurroundSpeakers);
    assert_eq!(out, vec![0.0, 0.0, 0.5]);
    let mut st = vec![0.0f32; 2];
    pass_through(&input, &mut st, &layout[..2], OutputMode::Headphones);
    assert!((st[0] - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
}
