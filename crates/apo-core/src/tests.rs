// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use assert_no_alloc::{AllocDisabler, assert_no_alloc};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

const STEREO: u32 = 0x3;
const S71: u32 = 0x63f;

fn cfg(enabled: bool, mode: OutputMode) -> DirectConfig {
    let mut c = DirectConfig::default();
    c.settings.enabled = enabled;
    c.settings.global.output_mode = mode;
    c
}

fn fmt(channels: usize, mask: u32) -> Format {
    Format {
        sample_rate: 48_000,
        channels,
        mask,
    }
}

/// Feed `input` through `p` in uneven chunks, like the audio engine does.
fn run(p: &mut Processor, input: &[f32], chunks: &[usize]) -> Vec<f32> {
    let ch = p.format().channels;
    let frames = input.len() / ch;
    let mut out = vec![0.0; input.len()];
    let mut pos = 0;
    let mut k = 0;
    while pos < frames {
        let n = chunks[k % chunks.len()].min(frames - pos);
        p.process(
            &input[pos * ch..(pos + n) * ch],
            &mut out[pos * ch..(pos + n) * ch],
            n,
        );
        pos += n;
        k += 1;
    }
    out
}

#[test]
fn bypass_delays_by_exactly_one_block() {
    let mut p = Processor::new(&cfg(false, OutputMode::Headphones), fmt(2, STEREO));
    let block = p.block;
    let mut input = vec![0.0f32; 4800 * 2];
    input[100 * 2] = 1.0; // left impulse at frame 100
    input[100 * 2 + 1] = -0.5;
    let out = run(&mut p, &input, &[480, 441, 7, 1024]);
    let at = out.iter().position(|v| *v != 0.0).expect("impulse") / 2;
    assert_eq!(at, 100 + block);
    assert_eq!(out[at * 2], 1.0);
    assert_eq!(out[at * 2 + 1], -0.5);
    assert_eq!(p.latency_frames(), block + p.engine.latency_frames());
}

#[test]
fn headphones_on_a_stereo_endpoint_render_audio() {
    let mut p = Processor::new(&cfg(true, OutputMode::Headphones), fmt(2, STEREO));
    let input: Vec<f32> = (0..48_000 * 2)
        .map(|i| ((i as f32) * 0.013).sin() * 0.3)
        .collect();
    let out = run(&mut p, &input, &[480]);
    assert!(out.iter().all(|v| v.is_finite()));
    let energy: f32 = out[out.len() / 2..].iter().map(|v| v * v).sum();
    assert!(energy > 1.0, "output energy {energy}");
}

#[test]
fn surround_endpoint_uses_its_own_speakers() {
    let p = Processor::new(&cfg(true, OutputMode::SurroundSpeakers), fmt(8, S71));
    assert_eq!(p.engine.output_channels(), 8);
    assert!(p.out_map.iter().all(Option::is_some));
    // Headphones on a 7.1 endpoint: binaural pair on FL/FR only.
    let p = Processor::new(&cfg(true, OutputMode::Headphones), fmt(8, S71));
    assert_eq!(p.out_map, vec![Some(0), Some(1)]);
}

#[test]
fn speaker_names() {
    use Channel::*;
    assert_eq!(speaker_name(&[FrontLeft, FrontRight]), "2.0");
    assert_eq!(
        speaker_name(&[FrontLeft, FrontRight, FrontCenter, Lfe, SideLeft, SideRight]),
        "5.1"
    );
    assert_eq!(speaker_name(&Channel::ALL), "7.1.4");
}

#[test]
fn processing_never_allocates() {
    for (mode, ch, mask) in [
        (OutputMode::Headphones, 2, STEREO),
        (OutputMode::StereoSpeakers, 2, STEREO),
        (OutputMode::SurroundSpeakers, 8, S71),
    ] {
        let mut p = Processor::new(&cfg(true, mode), fmt(ch, mask));
        let input = vec![0.1f32; 480 * ch];
        let mut out = vec![0.0f32; 480 * ch];
        for _ in 0..50 {
            assert_no_alloc(|| p.process(&input, &mut out, 480));
        }
    }
}

#[test]
fn live_processor_swaps_without_blocking() {
    let first = Processor::new(&cfg(true, OutputMode::Headphones), fmt(2, STEREO));
    let (mut live, slots) = LiveProcessor::new(first);
    assert!(live.processor().enabled);
    assert!(slots.offer(Processor::new(
        &cfg(false, OutputMode::Headphones),
        fmt(2, STEREO)
    )));
    assert!(slots.pending());
    // Can't offer twice before the audio thread takes it.
    assert!(!slots.offer(Processor::new(
        &cfg(false, OutputMode::Headphones),
        fmt(2, STEREO)
    )));
    let input = vec![0.0f32; 960];
    let mut out = vec![0.0f32; 960];
    assert_no_alloc(|| live.process(&input, &mut out, 480));
    assert!(!live.processor().enabled, "new processor in use");
    assert!(!slots.pending());
    // The retired one is freed by the next offer, off the audio thread.
    assert!(slots.offer(Processor::new(
        &cfg(true, OutputMode::Headphones),
        fmt(2, STEREO)
    )));
}

#[test]
fn shared_config_round_trip() {
    let dir = std::env::temp_dir().join(format!("os-apo-test-{}", std::process::id()));
    let shared = SharedConfig {
        path: dir.join("direct.json"),
    };
    // Missing file: defaults, never an error.
    assert_eq!(shared.read(), DirectConfig::default());
    let mut c = cfg(true, OutputMode::StereoSpeakers);
    c.revision = 7;
    c.preset = Some(PresetKind::Movie);
    shared.write(&c).expect("write");
    assert_eq!(shared.read(), c);
    assert!(shared.stamp().is_some());
    let _ = std::fs::remove_dir_all(dir);
}
