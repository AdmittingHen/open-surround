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
                let mut buf = vec![0u8; block * DEVICE_CHANNELS * 4];
                let mut carry: Vec<u8> = Vec::with_capacity(4);
                while !flag.load(Ordering::Relaxed) {
                    let n = match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut bytes = &buf[..n];
                    // Finish a sample split across reads.
                    if !carry.is_empty() {
                        let need = 4 - carry.len();
                        let take = need.min(bytes.len());
                        carry.extend_from_slice(&bytes[..take]);
                        bytes = &bytes[take..];
                        if carry.len() == 4 {
                            let _ = prod
                                .push(f32::from_le_bytes([carry[0], carry[1], carry[2], carry[3]]));
                            carry.clear();
                        }
                    }
                    let (whole, rest) = bytes.as_chunks::<4>();
                    for b in whole {
                        // Full ring: the mixer is behind; drop (it trims too).
                        let _ = prod.push(f32::from_le_bytes(*b));
                    }
                    carry.extend_from_slice(rest);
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
