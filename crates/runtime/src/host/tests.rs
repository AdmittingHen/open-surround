// SPDX-License-Identifier: AGPL-3.0-only
use std::time::{Duration, Instant};

use hrtf::{HeadSize, SphericalHead};
use layout_detect::Layout;
use renderers::{Engine, EngineConfig, EqSettings, GlobalParams, LayoutParams, OutputMode};

use super::*;
use crate::backend::TestBackend;

const SR: f32 = 48_000.0;

fn engine(g: GlobalParams) -> Engine {
    Engine::new(
        EngineConfig::new(SR),
        Arc::new(SphericalHead::new(HeadSize::Medium, SR)),
        g,
    )
}

fn noise51(frames: usize) -> Vec<f32> {
    let mut s = 7u32;
    let mut out = vec![0.0; frames * 12];
    for f in 0..frames {
        for c in [0usize, 1, 2, 3, 6, 7] {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            out[f * 12 + c] = ((s >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.4;
        }
    }
    out
}

fn wait_until(mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn streams_audio_and_reports_status() {
    let backend = TestBackend::new(48_000, 2);
    backend.push_input(&noise51(48_000));
    let ctl = Host::spawn(
        Box::new(backend.clone()),
        engine(GlobalParams::default()),
        HostConfig::default(),
    );
    assert!(
        wait_until(|| backend.pending_input() == 0),
        "input consumed"
    );
    assert!(wait_until(
        || ctl.status().snapshot().layout == Some(Layout::Surround51)
    ));
    let snap = ctl.status().snapshot();
    assert!(snap.running && snap.blocks > 100);
    assert!(snap.in_peak[0] > 0.0);
    assert!(snap.latency_ms > 0.0 && snap.latency_ms < 10.0);
    let out = backend.take_output();
    assert!(out.iter().any(|s| *s != 0.0));
    drop(ctl);
}

#[test]
fn layout_changes_apply_from_worker_thread() {
    let backend = TestBackend::new(48_000, 2);
    let mut ctl = Host::spawn(
        Box::new(backend.clone()),
        engine(GlobalParams::default()),
        HostConfig::default(),
    );
    let p = LayoutParams {
        front_angle_deg: 50.0,
        ..LayoutParams::default_for(Layout::Surround51)
    };
    // Rapid "slider drag": many updates, only the last must stick.
    for a in 20..=50 {
        let p = LayoutParams {
            front_angle_deg: a as f32,
            ..p
        };
        ctl.set_layout(Layout::Surround51, p).expect("send");
    }
    assert_eq!(ctl.layout_params(Layout::Surround51).front_angle_deg, 50.0);
    backend.push_input(&noise51(24_000));
    assert!(wait_until(|| backend.pending_input() == 0));
    drop(ctl);
}

#[test]
fn hrtf_eq_enable_and_stop_commands() {
    let backend = TestBackend::new(48_000, 2);
    let ctl = Host::spawn(
        Box::new(backend.clone()),
        engine(GlobalParams::default()),
        HostConfig::default(),
    );
    ctl.set_hrtf(Arc::new(SphericalHead::new(HeadSize::Large, SR)))
        .expect("hrtf");
    ctl.set_eq(EqSettings::default()).expect("eq");
    backend.push_input(&noise51(24_000));
    assert!(wait_until(|| backend.pending_input() == 0));

    ctl.set_enabled(false).expect("disable");
    assert!(wait_until(|| !ctl.status().snapshot().enabled));
    backend.take_output();
    backend.push_input(&noise51(4_800));
    assert!(wait_until(|| backend.pending_input() == 0));
    std::thread::sleep(Duration::from_millis(50));
    let out = backend.take_output();
    let input = noise51(4_800);
    // Bypass: left = FL + 0.707·FC exactly.
    let matched = (0..1000).any(|f| {
        let want = input[f * 12] + input[f * 12 + 2] * std::f32::consts::FRAC_1_SQRT_2;
        out.chunks(2)
            .any(|fr| (fr[0] - want).abs() < 1e-7 && want != 0.0)
    });
    assert!(matched, "bypass passes the input through");

    ctl.set_enabled(true).expect("enable");
    ctl.stop_until_format_changes().expect("stop");
    backend.push_input(&noise51(9_600));
    assert!(wait_until(|| ctl.status().snapshot().stopped));
    drop(ctl);
}

#[test]
fn output_mode_change_requires_restart() {
    let backend = TestBackend::new(48_000, 2);
    let mut ctl = Host::spawn(
        Box::new(backend),
        engine(GlobalParams::default()),
        HostConfig::default(),
    );
    let speakers = GlobalParams {
        output_mode: OutputMode::StereoSpeakers,
        ..GlobalParams::default()
    };
    assert_eq!(ctl.set_global(speakers), Ok(()), "2 → 2 channels is live");
    let surround = GlobalParams {
        output_mode: OutputMode::SurroundSpeakers,
        ..GlobalParams::default()
    };
    assert_eq!(ctl.set_global(surround), Err(ControlError::NeedsRestart));
}

#[test]
fn recovers_from_disconnects() {
    let backend = TestBackend::new(48_000, 2);
    backend.io.lock().unwrap().fail_reads = 2;
    let ctl = Host::spawn(
        Box::new(backend.clone()),
        engine(GlobalParams::default()),
        HostConfig::default(),
    );
    assert!(wait_until(|| ctl.status().snapshot().xruns >= 2));
    backend.push_input(&noise51(4_800));
    assert!(
        wait_until(|| backend.pending_input() == 0),
        "keeps running after errors"
    );
    let returned = ctl.shutdown();
    assert!(returned.is_some());
}

#[test]
fn keeps_playing_when_the_device_reports_a_large_queue() {
    // Real sound cards report 20–50 ms of their own buffering. Even if a
    // backend counts that as queued audio, playback must keep flowing.
    let backend = TestBackend::new(48_000, 2);
    backend.io.lock().expect("io").queue = Some(2400); // 50 ms, permanently
    let io = backend.clone();
    let blocks = 3000; // ~8 s of audio
    let frames = blocks * 128;
    backend.push_input(&noise51(frames));
    let ctl = Host::spawn(
        Box::new(backend),
        engine(GlobalParams::default()),
        HostConfig::default(),
    );
    assert!(wait_until(|| io.pending_input() == 0));
    std::thread::sleep(std::time::Duration::from_millis(200));
    drop(ctl);
    let out = io.take_output();
    let written = out.len() / 2;
    assert!(
        written as f64 > frames as f64 * 0.9,
        "wrote {written} of {frames} frames"
    );
    let energy: f32 = out.iter().map(|v| v * v).sum();
    assert!(energy > 1.0, "audible output");
}

/// A capture and a playback device on separate clocks: the playback side
/// takes `1 + drift` frames for every captured frame.
struct DriftBackend {
    shared: Arc<std::sync::Mutex<DriftIo>>,
    drift: f64,
    blocks_left: usize,
    t: usize,
}

#[derive(Default)]
struct DriftIo {
    queue: f64,
    max_queue: f64,
    underruns: usize,
    out: Vec<f32>,
    reads: usize,
}

impl Backend for DriftBackend {
    fn name(&self) -> String {
        "drift".into()
    }
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn output_channels(&self) -> usize {
        2
    }
    fn read(&mut self, buf: &mut [f32]) -> Result<(), BackendError> {
        if self.blocks_left == 0 {
            return Err(BackendError::Fatal("done".into()));
        }
        self.blocks_left -= 1;
        let frames = buf.len() / 12;
        buf.fill(0.0);
        for f in 0..frames {
            // f64 phase, wrapped: an f32 time loses precision over a minute.
            let x = (self.t % 48_000) as f64 * std::f64::consts::TAU * 220.0 / 48_000.0;
            buf[f * 12] = (0.3 * x.sin()) as f32;
            buf[f * 12 + 1] = (0.3 * (x + 0.5).sin()) as f32;
            self.t += 1;
        }
        // The playback device used this much since the last block.
        let mut io = self.shared.lock().expect("io");
        io.reads += 1;
        io.queue -= frames as f64 * (1.0 + self.drift);
        if io.queue < 0.0 {
            if io.reads > 400 {
                io.underruns += 1;
            }
            io.queue = 0.0;
        }
        Ok(())
    }
    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError> {
        let mut io = self.shared.lock().expect("io");
        io.queue += (buf.len() / 2) as f64;
        if io.reads > 400 {
            io.max_queue = io.max_queue.max(io.queue);
        }
        io.out.extend_from_slice(buf);
        Ok(())
    }
    fn output_queue_frames(&mut self) -> Option<usize> {
        Some(self.shared.lock().ok()?.queue as usize)
    }
}

#[test]
fn separate_clocks_are_followed_without_cuts_or_clicks() {
    // ±0.1 %: five times what the old frame-at-a-time correction could
    // follow; with it the queue grew until it was cut, again and again.
    for drift in [0.0, 0.001, -0.001] {
        let shared = Arc::new(std::sync::Mutex::new(DriftIo {
            queue: 384.0,
            ..DriftIo::default()
        }));
        let backend = DriftBackend {
            shared: shared.clone(),
            drift,
            blocks_left: 9_000, // 24 s
            t: 0,
        };
        let ctl = Host::spawn(
            Box::new(backend),
            engine(GlobalParams {
                room_mix: 0.0,
                ..GlobalParams::default()
            }),
            HostConfig::default(),
        );
        let start = Instant::now();
        while shared.lock().expect("io").reads < 9_000 {
            assert!(start.elapsed() < Duration::from_secs(300), "ran too slowly");
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(100));
        let cuts = ctl.status().snapshot().drift_adjustments;
        drop(ctl);
        let io = shared.lock().expect("io");
        assert_eq!(cuts, 0, "drift {drift}: audio was cut {cuts} times");
        assert_eq!(io.underruns, 0, "drift {drift}: ran dry");
        assert!(
            io.max_queue < 384.0 + 48.0 * 15.0,
            "drift {drift}: queue grew to {} frames",
            io.max_queue
        );
        let left: Vec<f32> = io.out.iter().step_by(2).copied().collect();
        let settled = &left[left.len() / 2..];
        let bend = settled
            .windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0f32, f32::max);
        let typical = settled[..48_000]
            .windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            bend < typical * 1.5,
            "drift {drift}: click {bend} vs {typical}"
        );
    }
}
