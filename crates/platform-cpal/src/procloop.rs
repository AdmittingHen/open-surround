// SPDX-License-Identifier: AGPL-3.0-only
//! Windows per-app capture: WASAPI process loopback (Windows 10 2004+)
//! records one process tree's audio, wherever it plays. Each app playing to
//! the Open Surround device gets one of these.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use dsp_core::DEVICE_CHANNELS;
use layout_detect::winmask;
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};

/// First Windows build with process loopback (10 2004).
const MIN_BUILD: u32 = 19041;

/// Whether this Windows can capture apps one by one.
pub fn supported() -> bool {
    sysinfo::System::kernel_version()
        .ok()
        .and_then(|v| {
            v.split('.')
                .next_back()
                .and_then(|b| b.trim().parse::<u32>().ok())
        })
        .is_some_and(|b| b >= MIN_BUILD)
}

/// One app's capture; stops when dropped.
pub struct ProcessCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for ProcessCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessCapture").finish_non_exhaustive()
    }
}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl ProcessCapture {
    /// Capture process `pid` (and its children) as interleaved
    /// 12-channel f32 at `rate`. `channels`: what to ask Windows for (the
    /// device's channel count); falls back to stereo.
    pub fn start(
        pid: u32,
        rate: u32,
        block: usize,
        channels: usize,
    ) -> Result<(Self, rtrb::Consumer<f32>), String> {
        // ~0.7 s of 12-channel audio.
        let (mut prod, cons) =
            rtrb::RingBuffer::new((rate as usize * 7 / 10).max(8 * block) * DEVICE_CHANNELS);
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let t_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name(format!("opensurround-app-{pid}"))
            .spawn(move || {
                let _ = wasapi::initialize_mta();
                let mut opened = None;
                let mut last_err = String::new();
                for ch in [channels.clamp(2, DEVICE_CHANNELS), 2] {
                    match open(pid, rate, ch) {
                        Ok(o) => {
                            opened = Some((o, ch));
                            break;
                        }
                        Err(e) => last_err = e,
                    }
                }
                let Some(((client, capture, event), ch)) = opened else {
                    let _ = ready_tx.send(Err(last_err));
                    return;
                };
                if let Err(e) = client.start_stream() {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                let routes = winmask::input_routes(winmask::mask_for(ch), ch);
                let mut bytes: VecDeque<u8> = VecDeque::new();
                let frame_bytes = ch * 4;
                let mut frame = [0.0f32; DEVICE_CHANNELS];
                while !t_stop.load(Ordering::Relaxed) {
                    // Silent apps send no events; wake up to check `stop`.
                    if event.wait_for_event(100).is_err() {
                        continue;
                    }
                    if capture.read_from_device_to_deque(&mut bytes).is_err() {
                        break;
                    }
                    while bytes.len() >= frame_bytes {
                        frame.fill(0.0);
                        for (c, route) in routes.iter().enumerate() {
                            let mut b = [0u8; 4];
                            for (i, v) in b.iter_mut().enumerate() {
                                *v = bytes[c * 4 + i];
                            }
                            let s = f32::from_le_bytes(b);
                            for &(slot, gain) in route {
                                frame[slot] += s * gain;
                            }
                        }
                        bytes.drain(..frame_bytes);
                        if prod.slots() >= DEVICE_CHANNELS {
                            for &v in &frame {
                                let _ = prod.push(v);
                            }
                        }
                    }
                }
                let _ = client.stop_stream();
            })
            .map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok((
                Self {
                    stop,
                    thread: Some(thread),
                },
                cons,
            )),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(format!("could not capture process {pid}: {e}"))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                Err(format!("capturing process {pid} timed out"))
            }
        }
    }
}

type Opened = (AudioClient, wasapi::AudioCaptureClient, wasapi::Handle);

fn open(pid: u32, rate: u32, channels: usize) -> Result<Opened, String> {
    let err = |e: wasapi::WasapiError| e.to_string();
    let mut client = AudioClient::new_application_loopback_client(pid, true).map_err(err)?;
    let format = WaveFormat::new(
        32,
        32,
        SampleType::Float,
        rate as usize,
        channels,
        Some(winmask::mask_for(channels)),
    );
    client
        .initialize_client(
            &format,
            Direction::Capture,
            StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: 0,
            },
            None,
        )
        .map_err(err)?;
    let event = client.set_get_eventhandle().map_err(err)?;
    let capture = client.get_audiocaptureclient().map_err(err)?;
    Ok((client, capture, event))
}
