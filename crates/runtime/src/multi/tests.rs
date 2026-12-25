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
            left: 20_000,
        }),
        cfg(),
    );
    ctl.add_app(7, app_input(480_000, 0.4), builder(), Mix::default());
    // (Waits rather than fixed sleeps: a busy machine builds engines slowly.)
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = std::time::Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait("listed", &|| {
        ctl.apps().snapshot().iter().any(|a| a.key == 7)
    });
    ctl.remove_app(7);
    wait("removed", &|| ctl.apps().snapshot().is_empty());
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

/// Plays like `Recorder`, and on every write delivers the next burst of
/// the app's audio, like a sound server handing over fragments.
struct Bursty {
    out: Arc<Mutex<Vec<f32>>>,
    left: usize,
    feed: rtrb::Producer<f32>,
    n: usize,
    /// Audio arrives only once the app is in the mix (as with a capture
    /// started for a new stream).
    go: Arc<std::sync::atomic::AtomicBool>,
}

/// Frames arriving per write: uneven, but one block (128) per write on
/// average.
const BURSTS: [usize; 8] = [192, 0, 320, 0, 0, 384, 128, 0];

impl Backend for Bursty {
    fn name(&self) -> String {
        "bursty".into()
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
        std::thread::sleep(Duration::from_micros(300));
        if !self.go.load(Ordering::Relaxed) {
            return Ok(());
        }
        for _ in 0..BURSTS[self.n % BURSTS.len()] {
            for ch in 0..DEVICE_CHANNELS {
                let _ = self.feed.push(if ch < 2 { 0.25 } else { 0.0 });
            }
        }
        self.n += 1;
        Ok(())
    }
}

/// Bursty arrival must still play gap-free once started.
#[test]
fn bursty_input_plays_without_gaps() {
    let (p, c) = rtrb::RingBuffer::<f32>::new(48_000 * DEVICE_CHANNELS);
    let out = Arc::new(Mutex::new(Vec::new()));
    let go = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ctl = MultiHost::spawn(
        Box::new(Bursty {
            out: out.clone(),
            left: 3000,
            feed: p,
            n: 0,
            go: go.clone(),
        }),
        cfg(),
    );
    ctl.add_app(
        1,
        c,
        builder(),
        Mix {
            volume: 1.0,
            passthrough: true,
        },
    );
    for _ in 0..5000 {
        if !ctl.apps().snapshot().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!ctl.apps().snapshot().is_empty(), "app added");
    go.store(true, Ordering::Relaxed);
    for _ in 0..4000 {
        if !ctl.status().snapshot().running && out.lock().expect("out").len() >= 3000 * 256 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(ctl);
    let out = out.lock().expect("out").clone();
    let left: Vec<f32> = out.iter().step_by(2).copied().collect();
    let start = left.iter().position(|v| *v > 0.1).expect("app played");
    let gaps = left[start..].iter().filter(|v| **v < 0.1).count();
    assert!(
        left.len() - start > 1000 * 128,
        "played {} frames",
        left.len() - start
    );
    assert_eq!(gaps, 0, "silent frames after the app started");
}

/// A sound shorter than the start-up buffer (a click, a short beep) still
/// plays once nothing more arrives.
#[test]
fn a_very_short_sound_still_plays() {
    let out = run(4000, |c| {
        c.add_app(
            1,
            app_input(100, 0.5),
            builder(),
            Mix {
                volume: 1.0,
                passthrough: true,
            },
        );
    });
    assert!(energy(&out) > 0.5, "short sound played: {}", energy(&out));
}

/// An app with nothing to play stops being processed, and comes back when
/// it plays again.
#[test]
fn idle_apps_are_skipped_and_resume() {
    let (mut p, c) = rtrb::RingBuffer::<f32>::new(48_000 * DEVICE_CHANNELS);
    let out = Arc::new(Mutex::new(Vec::new()));
    let go = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ctl = MultiHost::spawn(
        Box::new(Bursty {
            out: out.clone(),
            left: 2500,
            feed: rtrb::RingBuffer::new(1).0,
            n: 0,
            go: go.clone(),
        }),
        cfg(),
    );
    ctl.add_app(
        1,
        c,
        builder(),
        Mix {
            volume: 1.0,
            passthrough: true,
        },
    );
    // Silent for well over 3 s of blocks, then a sound.
    let block = cfg().block;
    let idle_blocks = 3 * 48_000 / block;
    for _ in 0..20_000 {
        if out.lock().expect("out").len() / 2 / block > idle_blocks + 200 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..8 * block {
        for ch in 0..DEVICE_CHANNELS {
            let _ = p.push(if ch < 2 { 0.5 } else { 0.0 });
        }
    }
    for _ in 0..4000 {
        if !ctl.status().snapshot().running {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = out.lock().expect("out").clone();
    assert!(
        out.iter().any(|v| *v > 0.3),
        "the app played again after being idle"
    );
}

/// Pass-through apps still report what they play (for the per-app
/// notices), and an app can be stopped until its format changes.
#[test]
fn pass_through_apps_report_their_layout() {
    // App 2 is fed as it plays (identical left and right: dual mono).
    let (feed, dual_mono) = rtrb::RingBuffer::<f32>::new(48_000 * DEVICE_CHANNELS);
    let ctl = MultiHost::spawn(
        Box::new(Bursty {
            out: Arc::new(Mutex::new(Vec::new())),
            left: 100_000,
            feed,
            n: 0,
            go: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        }),
        cfg(),
    );
    let pass = Mix {
        volume: 1.0,
        passthrough: true,
    };
    ctl.add_app(1, app_input(40_000, 0.5), builder(), pass);
    ctl.add_app(2, dual_mono, builder(), pass);
    ctl.add_app(3, app_input(40_000, 0.5), builder(), Mix::default());
    let mut snap = Vec::new();
    // Mono is reported after 2 s of it.
    for _ in 0..2000 {
        std::thread::sleep(Duration::from_millis(5));
        snap = ctl.apps().snapshot();
        if snap.len() == 3
            && snap.iter().all(|m| m.layout.is_some())
            && snap.iter().any(|m| m.key == 2 && m.mono)
        {
            break;
        }
    }
    let get = |k| *snap.iter().find(|m| m.key == k).expect("app");
    assert_eq!(get(1).layout, Some(Layout::Stereo));
    assert!(!get(1).mono, "stereo on pass-through");
    assert!(get(2).mono, "dual mono on pass-through is detected");
    assert!(!get(3).stopped);
    ctl.stop_until_format_changes(3);
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(5));
        if ctl
            .apps()
            .snapshot()
            .iter()
            .any(|m| m.key == 3 && m.stopped)
        {
            break;
        }
    }
    assert!(
        ctl.apps()
            .snapshot()
            .iter()
            .any(|m| m.key == 3 && m.stopped),
        "stopped until its format changes"
    );
}

#[test]
fn the_system_volume_scales_the_output() {
    let full = run(1500, |c| {
        c.add_app(1, app_input(240_000, 0.05), builder(), Mix::default())
    });
    let eighth = run(1500, |c| {
        c.status().set_master_volume(0.125);
        c.add_app(1, app_input(240_000, 0.05), builder(), Mix::default());
    });
    let db = 10.0 * (energy(&eighth) / energy(&full)).log10();
    assert!((db + 18.06).abs() < 1.0, "{db:.1} dB");
    let muted = run(1500, |c| {
        c.status().set_master_volume(0.0);
        c.add_app(1, app_input(240_000, 0.05), builder(), Mix::default());
    });
    // Only the first moments (the glide down from full) get through.
    assert!(energy(&muted[muted.len() / 4..]) < 1e-9);
}

#[test]
fn the_home_screen_meters_show_what_apps_play() {
    // The busiest moment the home screen saw during the run.
    let best = Arc::new(Mutex::new(crate::StatusSnapshot::default()));
    let b2 = best.clone();
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    run(6000, move |c| {
        let status = c.status().clone();
        c.add_app(1, app_input(240_000, 0.4), builder(), Mix::default());
        std::thread::spawn(move || {
            // Until the run ends (however long a busy machine takes).
            while !d2.load(Ordering::Relaxed) {
                let snap = status.snapshot();
                let mut b = b2.lock().expect("b");
                if snap.in_peak[0] > b.in_peak[0] {
                    *b = snap;
                }
                drop(b);
                std::thread::sleep(Duration::from_millis(2));
            }
        });
    });
    done.store(true, Ordering::Relaxed);
    let snap = best.lock().expect("b").clone();
    assert!(
        snap.in_peak[0] > 0.01 && snap.in_peak[1] > 0.01,
        "{:?}",
        snap.in_peak
    );
    assert!(snap.in_peak[2] == 0.0);
    assert!(
        snap.out_peak.iter().all(|p| *p > 0.01),
        "{:?}",
        snap.out_peak
    );
    assert!(snap.active.contains(Channel::FrontLeft) && snap.active.contains(Channel::FrontRight));
    assert_eq!(snap.layout, Some(Layout::Stereo));
}

/// A steady stereo 220 Hz tone, fed as it is played (up to 16 blocks
/// ahead: a real capture never holds back once its app has played, so the
/// mixer may ask for that much cushion), until `stop` is set.
fn tone_feeder(stop: Arc<AtomicBool>) -> rtrb::Consumer<f32> {
    let (mut p, c) = rtrb::RingBuffer::<f32>::new(48_000 * DEVICE_CHANNELS);
    std::thread::spawn(move || {
        let mut f = 0usize;
        while !stop.load(Ordering::Relaxed) {
            if p.slots() < p.buffer().capacity() - 16 * 128 * DEVICE_CHANNELS {
                std::thread::sleep(Duration::from_micros(50));
                continue;
            }
            for _ in 0..128 {
                let t = std::f32::consts::TAU * 220.0 * f as f32 / 48_000.0;
                for ch in 0..DEVICE_CHANNELS {
                    let v = match ch {
                        0 => 0.2 * t.sin(),
                        1 => 0.2 * t.cos(),
                        _ => 0.0,
                    };
                    let _ = p.push(v);
                }
                f += 1;
            }
        }
    });
    c
}

fn max_bend(out: &[f32]) -> f32 {
    let l: Vec<f32> = out.iter().step_by(2).copied().collect();
    l.windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn settings_changes_do_not_click() {
    // An app plays a steady tone; its engine is replaced and its surround
    // sliders (output volume) change while it plays.
    let stop = Arc::new(AtomicBool::new(false));
    let out = Arc::new(Mutex::new(Vec::new()));
    let ctl = MultiHost::spawn(
        Box::new(Recorder {
            out: out.clone(),
            left: 3000,
        }),
        cfg(),
    );
    ctl.add_app(1, tone_feeder(stop.clone()), builder(), Mix::default());
    std::thread::sleep(Duration::from_millis(150));
    for k in 0..6 {
        ctl.set_engine(1, builder());
        std::thread::sleep(Duration::from_millis(20));
        ctl.set_global(
            1,
            GlobalParams {
                room_mix: 0.0,
                output_gain_db: [-6.0, 0.0][k % 2],
                ..GlobalParams::default()
            },
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    for _ in 0..2000 {
        if !ctl.status().snapshot().running {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let xruns = ctl.status().snapshot().xruns;
    stop.store(true, Ordering::Relaxed);
    drop(ctl);
    let out = out.lock().expect("out").clone();
    let l: Vec<f32> = out.iter().step_by(2).copied().collect();
    let playing = l.iter().filter(|v| v.abs() > 0.01).count();
    assert!(
        playing > l.len() / 2,
        "the tone mostly played ({playing} of {})",
        l.len()
    );
    // A 220 Hz tone at this level bends ~0.0004 per sample; a jump between
    // engines or volumes would bend by a good part of the signal.
    let bend = max_bend(&out);
    assert!(bend < 0.01, "clicked: {bend} ({xruns} underruns)");
}

#[test]
fn the_inspected_app_reports_what_each_stage_did() {
    let snap = Arc::new(Mutex::new(None));
    let s2 = snap.clone();
    run(1500, move |c| {
        let apps = c.apps().clone();
        apps.insight.inspect(Some(7));
        // Fed as it plays: the mixer drops a backlog to keep latency low.
        let (mut feed, input) = rtrb::RingBuffer::<f32>::new(128 * DEVICE_CHANNELS * 64);
        std::thread::spawn(move || {
            let mut x = 12345u32;
            for _ in 0..3000 {
                while feed.slots() >= 128 * DEVICE_CHANNELS
                    && feed.slots() > feed.buffer().capacity() / 2
                {
                    for ch in 0..128 * DEVICE_CHANNELS {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        let v = if ch % DEVICE_CHANNELS < 2 {
                            ((x >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.5
                        } else {
                            0.0
                        };
                        let _ = feed.push(v);
                    }
                }
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        c.add_app(
            7,
            input,
            Box::new(|| {
                let mut e = Engine::new(
                    EngineConfig::new(48_000.0),
                    Arc::new(SphericalHead::new(HeadSize::Medium, 48_000.0)),
                    GlobalParams {
                        room_mix: 0.0,
                        ..GlobalParams::default()
                    },
                );
                e.set_eq(renderers::EqSettings {
                    dynamic: Some(eq::DynamicPreset::default_for(eq::PresetKind::Game)),
                    ..renderers::EqSettings::default()
                });
                e
            }),
            Mix::default(),
        );
        std::thread::spawn(move || {
            for _ in 0..400 {
                std::thread::sleep(Duration::from_millis(5));
                // While it plays (the run is faster than real time).
                let s = apps.insight.snapshot();
                let playing = s.in_peak[0] > 0.1;
                if s.blocks > 50 && playing {
                    *s2.lock().expect("snap") = Some(s);
                    return;
                }
            }
        });
    });
    let s = snap.lock().expect("snap").clone().expect("figures arrived");
    assert_eq!(s.key, Some(7));
    assert!(s.surround && !s.passthrough);
    assert!(
        s.in_peak[0] > 0.1 && s.in_peak[2] == 0.0,
        "its own channels: {:?}",
        s.in_peak
    );
    assert!(s.out_peak.iter().all(|p| *p > 0.01), "its output");
    // Wide stereo: surround sends part of it to the sides.
    assert!(
        s.slot_out[5] > 0.0 && s.slot_in[5] == 0.0,
        "{:?} {:?}",
        s.slot_in,
        s.slot_out
    );
    assert!(s.surround_change() > 0.05, "{}", s.surround_change());
    assert_eq!(s.dynamic.len(), 3, "the Game preset's bands");
    assert!(s.before_dynamic.iter().any(|v| *v != 0.0));
    assert_eq!(s.before_dynamic.len(), s.after_dynamic.len());
}
