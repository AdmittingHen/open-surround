// SPDX-License-Identifier: AGPL-3.0-only
//! Audio I/O abstraction. Each platform implements [`Backend`] on top of its
//! virtual device: read 12-channel blocks from it, write processed audio to
//! the real output device.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use dsp_core::DEVICE_CHANNELS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    /// The device went away or the server stopped; the host retries.
    Disconnected(String),
    /// Permanent failure (bad configuration).
    Fatal(String),
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackendError::Disconnected(m) => write!(f, "audio device disconnected: {m}"),
            BackendError::Fatal(m) => write!(f, "audio error: {m}"),
        }
    }
}

impl std::error::Error for BackendError {}

/// One live stream: virtual device in, real device out.
pub trait Backend: Send {
    /// Shown in the Device panel.
    fn name(&self) -> String;
    fn sample_rate(&self) -> u32;
    /// Channels written per frame (must match the engine's output).
    fn output_channels(&self) -> usize;
    /// Block until `buf` (interleaved 12-channel frames) is filled.
    fn read(&mut self, buf: &mut [f32]) -> Result<(), BackendError>;
    /// Queue interleaved output frames for playback (may block).
    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError>;
    /// Frames currently queued for playback, if known (drift control).
    fn output_queue_frames(&mut self) -> Option<usize> {
        None
    }
    /// Estimated latency of the device path in microseconds, if known.
    fn device_latency_us(&mut self) -> Option<u64> {
        None
    }
    /// Times the output device found nothing ready to play, if known.
    fn device_underruns(&mut self) -> Option<u64> {
        None
    }
}

/// Produces silence at real time; for running the UI with no audio device.
#[derive(Debug)]
pub struct NullBackend {
    rate: u32,
    channels: usize,
    started: std::time::Instant,
    frames: u64,
}

impl NullBackend {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate,
            channels,
            started: std::time::Instant::now(),
            frames: 0,
        }
    }
}

impl Backend for NullBackend {
    fn name(&self) -> String {
        "No audio device".into()
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn output_channels(&self) -> usize {
        self.channels
    }
    fn read(&mut self, buf: &mut [f32]) -> Result<(), BackendError> {
        buf.iter_mut().for_each(|s| *s = 0.0);
        self.frames += (buf.len() / DEVICE_CHANNELS) as u64;
        let due = std::time::Duration::from_secs_f64(self.frames as f64 / f64::from(self.rate));
        if let Some(wait) = due.checked_sub(self.started.elapsed()) {
            std::thread::sleep(wait);
        }
        Ok(())
    }
    fn write(&mut self, _buf: &[f32]) -> Result<(), BackendError> {
        Ok(())
    }
}

/// Shared buffers for [`TestBackend`].
#[derive(Debug, Default)]
pub struct TestIo {
    pub input: VecDeque<f32>,
    pub output: Vec<f32>,
    pub fail_reads: usize,
    /// Reported playback queue (frames), to exercise drift control.
    pub queue: Option<usize>,
}

/// Scripted backend for tests: reads from a queue (silence when empty, and
/// it ends the run when `stop_when_empty` is set), records everything written.
#[derive(Debug, Clone)]
pub struct TestBackend {
    pub io: Arc<Mutex<TestIo>>,
    rate: u32,
    channels: usize,
}

impl TestBackend {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            io: Arc::new(Mutex::new(TestIo::default())),
            rate,
            channels,
        }
    }

    pub fn push_input(&self, interleaved12: &[f32]) {
        self.io
            .lock()
            .expect("test io")
            .input
            .extend(interleaved12.iter().copied());
    }

    pub fn take_output(&self) -> Vec<f32> {
        std::mem::take(&mut self.io.lock().expect("test io").output)
    }

    pub fn pending_input(&self) -> usize {
        self.io.lock().expect("test io").input.len()
    }
}

impl Backend for TestBackend {
    fn name(&self) -> String {
        "Test backend".into()
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn output_channels(&self) -> usize {
        self.channels
    }
    fn read(&mut self, buf: &mut [f32]) -> Result<(), BackendError> {
        let mut io = self.io.lock().expect("test io");
        if io.fail_reads > 0 {
            io.fail_reads -= 1;
            return Err(BackendError::Disconnected("scripted failure".into()));
        }
        for s in buf.iter_mut() {
            *s = io.input.pop_front().unwrap_or(0.0);
        }
        drop(io);
        std::thread::sleep(std::time::Duration::from_micros(200));
        Ok(())
    }
    fn output_queue_frames(&mut self) -> Option<usize> {
        self.io.lock().ok()?.queue
    }

    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError> {
        self.io
            .lock()
            .expect("test io")
            .output
            .extend_from_slice(buf);
        Ok(())
    }
}
