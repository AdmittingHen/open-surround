// SPDX-License-Identifier: AGPL-3.0-only
//! Capturing one app's playback stream (per-app mixing).
//!
//! Uses the sound server's "monitor stream" feature through `parec
//! --monitor-stream`: PulseAudio records the stream itself, and
//! PipeWire's PulseAudio layer links the recorder straight to the app's
//! output node. The app keeps playing to the Open Surround sink (which
//! discards it); we hear only these per-app copies.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use dsp_core::DEVICE_CHANNELS;

use crate::{APP_NAME, CHANNEL_MAP};

/// A running capture of one stream; stops when dropped.
pub struct AppCapture {
    pub index: u32,
    child: Child,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for AppCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppCapture")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl AppCapture {
    /// Start capturing sink-input `index` as interleaved 12-channel f32 at
    /// `rate`; samples arrive in the returned ring.
    pub fn start(
        index: u32,
        rate: u32,
        block: usize,
    ) -> std::io::Result<(Self, rtrb::Consumer<f32>)> {
        let latency_ms = ((block * 2 * 1000) / rate.max(1) as usize).max(5);
        let mut child = Command::new("parec")
            .args([
                &format!("--monitor-stream={index}"),
                "--raw",
                "--format=float32le",
                &format!("--rate={rate}"),
                &format!("--channels={DEVICE_CHANNELS}"),
                &format!("--channel-map={CHANNEL_MAP}"),
                &format!("--latency-msec={latency_ms}"),
                &format!("--client-name={APP_NAME}"),
                "--stream-name=Open Surround app capture",
                // When the app's stream ends, PipeWire would otherwise move
                // this recording to the default source (the microphone),
                // playing the mic through the speakers: a feedback howl.
                // With these the recording ends (PipeWire 1.0) or stays
                // unlinked and silent (1.6) until we stop it.
                "--property=node.dont-reconnect=true",
                // WirePlumber 0.5: never link to a fallback source.
                "--property=node.dont-fallback=true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        // ~0.7 s of room; the mixer keeps the backlog far smaller.
        let (mut prod, cons) =
            rtrb::RingBuffer::<f32>::new(rate as usize * DEVICE_CHANNELS * 2 / 3);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name(format!("opensurround-capture-{index}"))
            .spawn(move || {
                let frame_bytes = DEVICE_CHANNELS * 4;
                let mut buf = vec![0u8; block * frame_bytes];
                // Bytes of a frame split across reads.
                let mut carry: Vec<u8> = Vec::with_capacity(frame_bytes);
                let mut frame = [0.0f32; DEVICE_CHANNELS];
                while !flag.load(Ordering::Relaxed) {
                    let n = match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    carry.extend_from_slice(&buf[..n]);
                    let whole = carry.len() / frame_bytes * frame_bytes;
                    for f in carry[..whole].chunks_exact(frame_bytes) {
                        for (v, b) in frame.iter_mut().zip(f.as_chunks::<4>().0) {
                            *v = f32::from_le_bytes(*b);
                        }
                        // Whole frames only: a dropped single sample would
                        // shift every channel after it.
                        if prod.slots() >= DEVICE_CHANNELS {
                            for &v in &frame {
                                let _ = prod.push(v);
                            }
                        }
                    }
                    carry.drain(..whole);
                }
            })?;
        Ok((
            Self {
                index,
                child,
                stop,
                thread: Some(thread),
            },
            cons,
        ))
    }

    /// Whether the capture is still running (the stream may have ended).
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for AppCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
