// SPDX-License-Identifier: AGPL-3.0-only
//! Windows low-latency playback (Windows 10+, IAudioClient3): runs the
//! output at the device's smallest shared-mode period, often 2.67 ms (128
//! frames at 48 kHz) instead of the usual 10 ms. Less sits in Windows'
//! buffer, and the mixer is asked for audio in small, even steps rather
//! than 10 ms gulps (which also lets each app keep a smaller cushion).
//!
//! Only used where it works as is: the device's mix format is float at our
//! sample rate with at least our channels, it offers a shorter period, and
//! no other app holds the device at another period. Otherwise the caller
//! falls back to the regular (cpal) output.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use wasapi::{DeviceEnumerator, Direction, SampleType, TimingMode};

use crate::Shared;
use crate::period::{choose_period, fill_up_to};

/// A running low-latency output; stops when dropped.
pub(crate) struct LowLatencyOut {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Device period in frames (for display / pacing).
    pub period: u32,
}

impl Drop for LowLatencyOut {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Start playing from `cons` (interleaved, `channels` per frame) on the
/// render device named `name` (Windows' friendly name). On failure the
/// ring comes back (when it can) so the caller can use it elsewhere.
pub(crate) fn start(
    name: &str,
    rate: u32,
    channels: usize,
    block: usize,
    cons: rtrb::Consumer<f32>,
    shared: Arc<Shared>,
) -> Result<LowLatencyOut, (String, Option<rtrb::Consumer<f32>>)> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, (String, rtrb::Consumer<f32>)>>();
    let name = name.to_owned();
    let t_stop = stop.clone();
    let thread = std::thread::Builder::new()
        .name("opensurround-lowlat".into())
        .spawn(move || {
            let _ = wasapi::initialize_mta();
            match open(&name, rate, channels, block as u32) {
                Err(e) => {
                    let _ = ready_tx.send(Err((e, cons)));
                }
                Ok(o) => {
                    let _ = ready_tx.send(Ok(o.period));
                    render(o, cons, channels, &shared, &t_stop);
                }
            }
        })
        .map_err(|e| (e.to_string(), None))?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(period)) => Ok(LowLatencyOut {
            stop,
            thread: Some(thread),
            period,
        }),
        Ok(Err((e, cons))) => {
            let _ = thread.join();
            Err((e, Some(cons)))
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            Err(("low-latency output timed out".into(), None))
        }
    }
}

/// Run the device named `name` at its shortest period by playing silence
/// to it. Used on the virtual cable apps play to: Windows then mixes (and
/// hands us) each app's audio every few milliseconds instead of every
/// 10 ms. `None` if the device can't.
pub(crate) fn keep_fast(name: &str, rate: u32, block: usize) -> Option<LowLatencyOut> {
    // Its own counters: silence here is not our output running dry.
    let shared = Arc::new(Shared::default());
    let (_never_fed, cons) = rtrb::RingBuffer::<f32>::new(2);
    match start(name, rate, 2, block, cons, shared) {
        Ok(l) => Some(l),
        Err((why, _)) => {
            eprintln!("open-surround: \"{name}\" stays at its usual period ({why})");
            None
        }
    }
}

struct Opened {
    client: wasapi::AudioClient,
    render: wasapi::AudioRenderClient,
    event: wasapi::Handle,
    period: u32,
    device_channels: usize,
    rate: u32,
}

fn open(name: &str, rate: u32, channels: usize, block: u32) -> Result<Opened, String> {
    let e = |e: wasapi::WasapiError| e.to_string();
    let devices = DeviceEnumerator::new().map_err(e)?;
    let collection = devices
        .get_device_collection(Direction::Render)
        .map_err(e)?;
    let device = (&collection)
        .into_iter()
        .flatten()
        .find(|d| d.get_friendlyname().is_ok_and(|n| n == name))
        .ok_or_else(|| format!("\"{name}\" not found"))?;
    let mut client = device.get_iaudioclient().map_err(e)?;
    let mix = client.get_mixformat().map_err(e)?;
    if mix.get_samplespersec() != rate {
        return Err(format!(
            "device runs at {} Hz, the engine at {rate} Hz",
            mix.get_samplespersec()
        ));
    }
    if mix.get_subformat().map_err(e)? != SampleType::Float || mix.get_bitspersample() != 32 {
        return Err("device mix format is not 32-bit float".into());
    }
    let device_channels = usize::from(mix.get_nchannels());
    if device_channels < channels {
        return Err(format!(
            "device has {device_channels} channels, the engine writes {channels}"
        ));
    }
    let p = client.get_shared_mode_engine_period(&mix).map_err(e)?;
    let period = choose_period(p.min, p.fundamental, p.default, block)
        .ok_or_else(|| format!("no shorter period than {} frames", p.default))?;
    client
        .initialize_shared_audio_stream(&mix, TimingMode::Events, period)
        .map_err(e)?;
    let event = client.set_get_eventhandle().map_err(e)?;
    let render = client.get_audiorenderclient().map_err(e)?;
    Ok(Opened {
        client,
        render,
        event,
        period,
        device_channels,
        rate,
    })
}

fn render(
    o: Opened,
    mut cons: rtrb::Consumer<f32>,
    channels: usize,
    shared: &Shared,
    stop: &AtomicBool,
) {
    let dc = o.device_channels;
    let buffer_frames = o.client.get_buffer_size().unwrap_or(o.period * 2) as usize;
    let mut bytes = vec![0u8; buffer_frames * dc * 4];
    // Each wake-up asks for about one period.
    shared
        .out_callback_samples
        .store(u64::from(o.period) * channels as u64, Ordering::Relaxed);
    // Start with silence in the buffer.
    if let Ok(free) = o.client.get_available_space_in_frames() {
        let n = (free as usize).min(buffer_frames) * dc * 4;
        let _ = o.render.write_to_device(&bytes[..n], None);
    }
    if let Err(err) = o.client.start_stream() {
        shared.fail(format!("playback: {err}"));
        return;
    }
    while !stop.load(Ordering::Relaxed) {
        if o.event.wait_for_event(200).is_err() {
            // No wake-up for 200 ms: the device stopped.
            shared.fail("playback: the device stopped".into());
            break;
        }
        let free = match o.client.get_available_space_in_frames() {
            Ok(f) => (f as usize).min(buffer_frames),
            Err(err) => {
                shared.fail(format!("playback: {err}"));
                break;
            }
        };
        // Keep about two periods in Windows' buffer, not all of it (it may
        // be much larger than that).
        let free = fill_up_to(buffer_frames - free, free, 2 * o.period as usize);
        if free == 0 {
            continue;
        }
        let have = cons.slots() / channels.max(1);
        if have < free {
            shared.underruns.fetch_add(1, Ordering::Relaxed);
        }
        let take = have.min(free);
        let out = &mut bytes[..free * dc * 4];
        out.fill(0);
        if let Ok(chunk) = cons.read_chunk(take * channels) {
            let (a, b) = chunk.as_slices();
            for (k, v) in a.iter().chain(b).enumerate() {
                let (f, c) = (k / channels, k % channels);
                let at = (f * dc + c) * 4;
                out[at..at + 4].copy_from_slice(&v.to_le_bytes());
            }
            chunk.commit_all();
        }
        if let Err(err) = o.render.write_to_device(out, None) {
            shared.fail(format!("playback: {err}"));
            break;
        }
        // What's in Windows' buffer now (frames → µs).
        if let Ok(pad) = o.client.get_current_padding() {
            let us = u64::from(pad) * 1_000_000 / u64::from(o.rate.max(1));
            shared.out_device_us.store(us, Ordering::Relaxed);
        }
    }
    let _ = o.client.stop_stream();
}
